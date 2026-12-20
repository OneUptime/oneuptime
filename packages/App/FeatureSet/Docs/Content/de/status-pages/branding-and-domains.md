# Statusseiten – Branding & Domains

Ihre Statusseite ist der eine OneUptime-Bildschirm, den Ihre Kunden ansehen; sie sollte also wie Ihre eigene aussehen und unter Ihrer eigenen Domain erreichbar sein, etwa `status.yourcompany.com`. Diese Seite geht die Seite **Branding** Karte für Karte durch und bringt die Statusseite dann auf Ihre Domain: Domain hinzufügen, ihre DNS-Einträge hinzufügen, und das kostenlose SSL-Zertifikat folgt von selbst.

> [!TIP]
> Neu hier? Folgen Sie zuerst der Anleitung: [Eine Statusseite veröffentlichen](/docs/guides/status-page).

:::cards
- [Die Seite Branding](#die-seite-branding): Logo, Design, Titel, Favicon, Links, Fußzeile, Farben und Sprachen.
- [Eigenes HTML, CSS und JavaScript](#eigenes-html-css-und-javascript): Alles, was die eingebauten Einstellungen nicht abdecken.
- [Eigene Domains](#eigene-domains): Ihr eigener Hostname, mit einem kostenlosen Zertifikat.
- [Die Spalte Status](#die-spalte-status-der-domain-lesen): Wo jede Domain auf ihrem Weg zu HTTPS steht.
:::

## Wo jede Branding-Einstellung liegt

Öffnen Sie eine Statusseite: Der Abschnitt **Branding** ihres Seitenmenüs hat drei Einträge:

| Seite | Was Sie dort festlegen |
| ---- | ------------------ |
| **Branding** | Logo und Titelbild, das Design (hell, dunkel oder wie das Gerät jedes Besuchers eingestellt ist), Header-Links, der Einleitungstext, die Copyright-Zeile und die Footer-Links. Eingeklappt unter **Weitere Einstellungen**: der Seitentitel und die Suchmaschinenbeschreibung, das Favicon, die Farben des Verlaufsdiagramms, die Sprachen und die Suchmaschinenindexierung. |
| **Benutzerdefinierte Domains** | Ihre eigene Domain, ihr DNS-Eintrag und ihr kostenloses SSL-Zertifikat. |
| **HTML, CSS und JavaScript** | Header-HTML, Footer-HTML, eigenes CSS, eigenes JavaScript. |

Drei Dinge, die nach Branding aussehen, liegen stattdessen unter **Statusseiten → Ihre Seite → Erweitert → Einstellungen** (`{id}/settings`), weil sie bestimmen, was die Seite zeigt, und nicht, wie sie aussieht: der Gesamtprozentsatz der Verfügbarkeit, welche Monitorstatus gegen die Verfügbarkeit zählen, und die Zeile „Powered by OneUptime“. Die ersten beiden sind Zeilen der Karte **Was Ihre Statusseite zeigt** dort, und die Zeile hat direkt darunter eine eigene Karte, eingeklappt unter **Weitere Einstellungen**.

Das Branding war früher auf getrennte Bildschirme **Wesentliches Branding**, **Kopfzeile**, **Fußzeile**, **Übersichtsseite** und **Sprachen** verteilt. Ihre alten Adressen (`{id}/header-style`, `{id}/footer-style`, `{id}/overview-page-branding` und `{id}/languages`) öffnen jetzt die Seite **Branding**, sodass alte Lesezeichen und Links weiter funktionieren.

## Die Seite Branding

**Statusseiten → Ihre Seite → Branding → Branding** (`{id}/branding`). Jede Karte speichert für sich. Nach dem Logo und dem Design folgen die Karten Ihrer Statusseite von oben nach unten: die Links des Headers, der Einleitungstext oben auf der Übersicht, dann die Fußzeile. Was wenige ändern, ist unten unter **Weitere Einstellungen** eingeklappt: der Titel und die Suchmaschinenbeschreibung, das Favicon, die Farben des Verlaufsdiagramms, die Sprachen und die Suchmaschinenindexierung.

### Logo und Titelbild

Die erste Karte, **Logo und Titelbild**, hat eine Schaltfläche **Bilder bearbeiten**, die zwei Schritte öffnet:

| Schritt | Felder |
| ---- | ------ |
| **Logo** | Der Logo-Upload (Platzhalter `Upload logo`), **Logo für dunkles Design** (Platzhalter `Upload logo for the dark theme`), ein optionales Logo für einen dunklen Hintergrund, und **Alternativtext des Logos** (Platzhalter `Logo of My Company`). Lassen Sie den Alternativtext leer, wird stattdessen der Titel der Statusseite verwendet. |
| **Titelbild** | **Titelbild**, ein Upload (Platzhalter `Upload cover image`) für das breite Banner hinter dem Header, und **Alternativtext des Titelbilds**. Lassen Sie den Alternativtext leer, wenn das Titelbild rein dekorativ ist. |

Das Logo, das Logo für dunkles Design, das Titelbild und das Favicon sind Dateien, die im eigenen Projekt der Statusseite hochgeladen wurden, und das wird bei jedem Speichern geprüft – aus dem Dashboard, der API, Terraform oder einem Workflow. Eine Datei, die in einem anderen Projekt hochgeladen wurde, wird mit denselben Worten abgelehnt wie eine Datei, die nicht mehr existiert: "The logo's file could not be found. Upload the logo again.", "The dark theme logo's file could not be found. Upload the dark theme logo again.", "The cover image's file could not be found. Upload the cover image again." oder "The favicon's file could not be found. Upload the favicon again." Das Bild auf der Seite erneut hochzuladen behebt das.

Ihre Statusseite zeigt nur Bilder ihres eigenen Projekts; ein Bild, das sie nicht zeigen kann, wird weggelassen, als hätte die Seite keines. Das Dashboard, die API und Terraform lesen die Bilder der Seite genauso: Ein Bild eines anderen Projekts kommt als gar kein Bild zurück. Die E-Mails, die die Seite sendet – an Abonnenten und an private Benutzer zu ihrer Anmeldung –, zeigen ihr Logo genauso: Ein Logo, das die Seite nicht zeigen kann, wird auch darin weggelassen, statt als defektes Bild zu erscheinen.

Diese E-Mails tragen das Logo in sich, sodass es auch dort angezeigt wird, wo ein E-Mail-Programm keine Bilder aus dem Internet lädt oder OneUptime nicht erreicht: Ein PNG-, JPEG-, GIF-, WebP- oder SVG-Logo kommt als Bild in der Größe des E-Mail-Kopfes hinein. Ein SVG-Logo, dessen Schriftzug aus Text statt aus Formen besteht, wird stattdessen von seiner Adresse geladen, weil der Server keine Schriftart hat, mit der er die Wörter zeichnen könnte: Wandeln Sie den Text in Ihrem Designprogramm in Pfade um, oder laden Sie ein PNG hoch.

### Design

Die Karte **Design**, direkt unter dem Logo, legt fest, wie die Seite für ihre Besucher aussieht. Wählen Sie eine ihrer drei Möglichkeiten, und sie wird sofort gespeichert; es gibt keine Schaltfläche **Bearbeiten**.

| Auswahl | Was Besucher sehen |
| ------ | ----------------- |
| **Hell** | Die helle Seite, egal wie ihr Gerät eingestellt ist. Statusseiten, die vor dieser Einstellung angelegt wurden, sind **Hell**, sie sehen also aus wie immer. |
| **Dunkel** | Die dunkle Seite, egal wie ihr Gerät eingestellt ist. |
| **Wie das Gerät des Besuchers** | Hell oder dunkel, wie ihr Gerät eingestellt ist, und die Seite wechselt mit dem Gerät, solange sie offen ist. Eine Schaltfläche mit Sonne oder Mond in der Fußzeile der Seite lässt Besucher umschalten, und ihr Browser merkt sich die Wahl. |

Auf der dunklen Seite steht das Logo auf einem hellen Hintergrund, sodass auch ein Logo für eine weiße Seite gut zu sehen bleibt. Eine Seite mit einem **Logo für dunkles Design** zeigt auf der dunklen Seite stattdessen dieses, so wie es ist, ohne Hintergrund, im Header und auf ihren Anmeldeseiten. Die E-Mails, die die Seite sendet, zeigen immer das Logo.

Unter der Adresse der Seite bei OneUptime, `/status-page/:id`, hat auch eine Seite mit **Hell** oder **Dunkel** die Schaltfläche mit Sonne oder Mond in der Fußzeile, sodass Sie sie im anderen Design sehen können, mit ihrem **Logo für dunkles Design**, bevor Sie eines wählen. Eine Wahl dort gilt, bis die Seite neu geladen wird, und wird nicht gespeichert, sodass die Seite immer in ihrem eigenen Design öffnet, für Sie und für alle anderen, die diese Adresse öffnen. Auf den eigenen Domains der Seite hat eine Seite mit **Hell** oder **Dunkel** keine Schaltfläche.

Eine Statusseite, die ab jetzt angelegt wird, beginnt mit **Wie das Gerät des Besuchers**. Über die API und Terraform heißt das Feld `theme`, mit einem der Werte `Light`, `Dark` oder `System` (**Wie das Gerät des Besuchers**), genau so geschrieben; jeder andere Wert wird abgelehnt. Eine Terraform-Konfiguration, die kein `theme` setzt, bekommt `Light`, sodass eine Konfiguration von vor dieser Einstellung nie eine Änderung an einer Seite plant, die sie verwaltet.

Das Design steht im HTML der Seite, die Seite wird also von Anfang an darin gezeichnet: Eine dunkle Seite blitzt beim Laden nicht weiß auf, und der Browser zeichnet seine Scrollleisten, seine Formularfelder und auf Telefonen seine Adressleiste passend dazu. Jeder Teil der Seite folgt ihm, auch die Anmeldeseite einer privaten Statusseite. Die Verfügbarkeitsbalken behalten die Farben, die Sie gewählt haben. Auf der dunklen Seite bekommt Text in einer Statusfarbe einen helleren Ton dieser Farbe, wo die Farbe selbst schwer zu lesen wäre, und ein Balken, der zu dunkel ist, um ihn zu sehen, bekommt einen helleren Rand.

Ihr eigenes CSS und HTML gilt in beiden Designs; [Eigenes HTML, CSS und JavaScript](#eigenes-html-css-und-javascript) sagt, wie Sie das dunkle gestalten.

### Header-Links

Die Tabelle **Header-Links** enthält die Links im Header der Statusseite, etwa zu Ihrer Website, Ihrer Dokumentation oder einem Support-Portal. Jeder Link hat einen **Titel** und einen **Link** (eine URL, Platzhalter `https://link.com`), und Sie ordnen sie durch Ziehen. Ohne Links sagt die Tabelle, wofür sie da sind, mit **Header-Link hinzufügen** darunter.

To add a tab in the page itself, enter a **Title**, leave **Link** empty, and open **More fields** to enter a **Navigation Path**: `/incidents`, `/announcements`, or `/scheduled-events`. An incident path can select a category, such as `/incidents?category=security` (or `category=uncategorized`). A tab appears only while its destination is published.

The built-in tabs keep working, and selecting the built-in Incidents tab clears the category filter. External links still open in a new tab.

You can add up to three custom tabs and external links in total. Drag them to set their order, or turn on **Hidden** under **More fields** to keep a row without showing it to visitors. Check the live preview after saving.

### Einleitungstext

Der **Einleitungstext** ist das Erste, was Besucher auf der Übersicht der Statusseite lesen, über den Ankündigungen, dem Gesamtstatus und Ihren Ressourcen. **Einleitungstext bearbeiten** öffnet ein Markdown-Feld. Früher hieß er **Beschreibung der Übersichtsseite**. Nutzen Sie ihn für einen Satz Kontext: was diese Seite abdeckt und wohin man sich für Support wendet. Ein Bild, das Sie hineinsetzen, wird jedem Besucher der Seite gezeigt.

### Drei Beschreibungen, drei Leser

Eine Statusseite hat drei Beschreibungen, jede danach benannt, wer sie liest:

| Feld | Wo es festgelegt wird | Wer es liest |
| --- | --- | --- |
| **Interne Beschreibung** | Die Karte **Statusseiten-Details** auf der **Übersicht** der Seite | Nur Ihr Team. Besucher sehen sie nie. |
| **Suchmaschinenbeschreibung** | **Titel und Suchmaschinenbeschreibung**, unter **Weitere Einstellungen** auf **Branding** | Suchmaschinen und Linkvorschauen. |
| **Einleitungstext** | **Einleitungstext** auf **Branding** | Besucher, oben auf der Statusseite. |

Um zu ändern, was Besucher auf der Seite lesen, bearbeiten Sie den **Einleitungstext**.

### Fußzeile

- **Copyright-Informationen** – **Copyright bearbeiten** öffnet ein Feld, **Copyright-Informationen**, mit dem Platzhalter `Acme, Inc.`.
- **Footer-Links** – dasselbe Paar aus **Titel** und **Link** wie bei den Header-Links, durch Ziehen geordnet und mit **Footer-Link hinzufügen** hinzugefügt.

Header-Links dienen der Navigation; Footer-Links dem Kleingedruckten, etwa Rechtliches, Datenschutz und Nutzungsbedingungen.

### Weitere Einstellungen

Der letzte Abschnitt der Seite ist unter **Weitere Einstellungen** eingeklappt, weil nur wenige ändern, was darin ist. Eingeklappt nennt sein Kopf seine ersten vier Abschnitte – **Titel und Suchmaschinenbeschreibung**, **Favicon**, **Standard-Balkenfarbe** und **Regeln für Balkenfarben** –, dann, wie viele es noch gibt (**Sprachen** und **Suchmaschinenindexierung**), und zeigt jeden, der von dem abweicht, womit eine neue Statusseite beginnt: einen Seitentitel oder eine Suchmaschinenbeschreibung, ein Favicon, eine andere Standard-Balkenfarbe als das Grün, mit dem jede Seite beginnt, andere Balkenfarbenregeln als die empfohlenen, eine andere Standardsprache als Englisch, eine kürzere Liste von Sprachen oder ausgeschaltete Suchmaschinenindexierung. Klicken Sie darauf, um ihn zu öffnen: Es ist eine Karte, ihre Abschnitte untereinander, jeder mit eigenem Titel, durch Trennlinien getrennt.

**Titel und Suchmaschinenbeschreibung sowie Favicon.** Sie legen sie einmal fest, wenn überhaupt, und keins von beiden ist das, was Besucher auf der Seite lesen – das ist der **Einleitungstext**.

- **Titel und Suchmaschinenbeschreibung** – der Name der Seite im Browser-Tab und in E-Mails an Abonnenten sowie die Beschreibung, die Suchmaschinen zeigen. **Bearbeiten** öffnet **Seitentitel** (Platzhalter `e.g., Acme Status`) und **Suchmaschinenbeschreibung**. Suchmaschinen und Linkvorschauen zeigen diese an; schreiben Sie sie also für einen Kunden, nicht für Ihr Team.
- **Favicon** – **Favicon bearbeiten** öffnet den Upload **Favicon**: das kleine Symbol im Browser-Tab.

**Farben des Verlaufsdiagramms.** Neben dem **Design** sind das die einzigen eingebauten Farbeinstellungen einer Statusseite. Jeder Balken des Verfügbarkeitsverlaufs ist ein Tag.

- **Standard-Balkenfarbe** – **Standard-Balkenfarbe bearbeiten** öffnet die Farbauswahl **Standard-Balkenfarbe**. Es ist die Farbe eines Tages, auf den keine Balkenfarbenregel passt. Jede neue Statusseite beginnt mit Grün.
- **Regeln für Balkenfarben** – eine geordnete Tabelle von Regeln, die Sie durch Ziehen sortieren. Jede Regel hat **Wenn die Verfügbarkeit in % größer oder gleich ist als** und **Dann diese Balkenfarbe verwenden**; die Spalten der Tabelle lauten `When Uptime Percent >=` und `Then, Bar Color is`. Die Regeln werden von oben geprüft, und die erste, die die Verfügbarkeit eines Tages erreicht, bestimmt seine Farbe; halten Sie höhere Prozentwerte also über niedrigeren: Eine Regel unter einer mit gleichem oder niedrigerem Prozentwert färbt nie einen Tag. Die Farbe einer neuen Regel ist schon gewählt, eine, die die anderen Regeln noch nicht verwenden; wählen Sie stattdessen die gewünschte.
- **Vorschau der Balkenfarben** – jede Farbe, die ein Tag annehmen kann, so, wie die meisten Menschen sie sehen (**Volles Farbsehen**), und so, wie Menschen mit Rot-Grün-Sehschwäche sie sehen (**Deuteranopie (Rot-Grün)**, **Protanopie (Rot-Grün)**). Sie warnt, wenn zwei Farben für sie gleich aussehen und wenn eine Regel nie einen Tag färbt.

Ein Tag, für den die Seite keine Daten hat, wird immer grau mit diagonalen Streifen gezeichnet, was die Regeln auch sagen. Ohne Regeln erhält ein Tag die Farbe des schwerwiegendsten Monitorstatus, den er hatte, und sei es noch so kurz: Zwei Minuten Offline färben den ganzen Tag in der Farbe von Offline. Deshalb beginnt eine im Dashboard erstellte Statusseite mit den empfohlenen Regeln, die einen Tag danach färben, wie lange er ausgefallen war:

| Wenn die Verfügbarkeit in % mindestens | Balkenfarbe | An einem vollen Tag |
| ------------------------- | --------- | ------------- |
| 100 | `#22c55e` Grün | Kein Ausfall |
| 99 | `#fde047` Hellgelb | Bis zu 14 Minuten 24 Sekunden Ausfall |
| 95 | `#c2410c` Dunkelorange | Bis zu 72 Minuten Ausfall |
| 0 | `#7f1d1d` sehr dunkles Rot | Mehr als 72 Minuten Ausfall |

Die Verfügbarkeit eines Tages wird über den Teil des Tages gemessen, für den es Daten gibt, und zählt die unter **Zählt als Ausfallzeit** gewählten Status. Die empfohlenen Farben unterscheiden sich in der Helligkeit wie im Farbton, sodass Menschen mit Rot-Grün-Sehschwäche, etwa jeder zwölfte Mann, sie auseinanderhalten können; das Grün von Operational und das Rot von Offline, mit denen die Monitorstatus beginnen, sehen für sie fast gleich aus. Eine Seite, die vor diesen Regeln oder über die API oder Terraform erstellt wurde, hat keine Regeln, bis Sie welche hinzufügen: Eine leere Tabelle **Regeln für Balkenfarben** und **Vorschau der Balkenfarben** bieten beide **Empfohlene Regeln verwenden** an. Senden Sie über die API `"miscDataProps": {"addRecommendedBarColorRules": true}` mit der Anfrage, die die Statusseite erstellt.

Wie viele Tage das Diagramm abdeckt, wird nicht hier festgelegt. Das ist **Verfügbarkeitsverlauf** in der Karte **Was Ihre Statusseite zeigt** unter **Erweitert → Einstellungen**, von 1 bis 90 Tagen. Welche Monitorstatus als ausgefallen zählen, ist **Zählt als Ausfallzeit**, in derselben Zeile dieser Karte.

**Sprachen.** Der Abschnitt **Sprachen** legt die Sprachauswahl fest, die Besucher in der Fußzeile der Seite erhalten. **Sprachen bearbeiten** öffnet zwei Felder:

| Feld | Was es tut |
| ----- | ------------ |
| **Standardsprache** | Die Sprache, die Erstbesucher sehen, gewählt aus einer Liste, die jede Sprache in ihrer eigenen Schreibweise und auf Englisch nennt (`Deutsch (German)`). Sie steht standardmäßig auf Englisch, und Besucher können jederzeit in der Fußzeile wechseln. Abonnenten werden ebenfalls in ihr angeschrieben, es sei denn, sie haben die Seite beim Abonnieren in einer anderen Sprache gelesen. |
| **Aktivierte Sprachen** | Eine Mehrfachauswahl, Platzhalter `All languages`. Lassen Sie sie leer, wird jede unterstützte Sprache angeboten; wählen Sie einige, listet die Fußzeile nur diese. |

Achtzehn Sprachen werden mit OneUptime ausgeliefert: Englisch, Deutsch, Französisch, Spanisch, Italienisch, Portugiesisch, Niederländisch, Dänisch, Norwegisch, Schwedisch, Russisch, Japanisch, Koreanisch, Chinesisch (vereinfacht), Chinesisch (traditionell), Hindi, Persisch und Arabisch. Persisch und Arabisch werden von rechts nach links gelesen, deshalb ist eine Seite in einer dieser Sprachen von rechts her aufgebaut, von Anfang an, wenn diese Sprache ihre Standardsprache ist. Ihre Verfügbarkeitsbalken beginnen trotzdem links mit dem ältesten Tag.

**Suchmaschinenindexierung.** Ein Schalter, **Suchmaschinen die Indexierung dieser Statusseite erlauben**, entscheidet, ob Google, Bing und andere Suchmaschinen die Seite aufnehmen dürfen. Er ist standardmäßig an. Es gibt keine Schaltfläche **Bearbeiten**: Der Schalter speichert in dem Moment, in dem Sie ihn umlegen. Schalten Sie ihn aus, wird die Seite mit `noindex, nofollow` ausgeliefert (einem robots-Meta-Tag und einem `X-Robots-Tag`-Header); jeder mit dem Link kann sie weiterhin öffnen. Suchmaschinen können einige Wochen brauchen, um eine bereits indexierte Seite zu entfernen. Der Schalter gilt nur für die Seite unter ihren benutzerdefinierten Domains. Ihre Vorschau-URL wird immer mit `noindex, nofollow` ausgeliefert, sodass eine Statusseite erst in Suchergebnissen erscheint, wenn sie eine benutzerdefinierte Domain hat.

> [!TIP]
> Schalten Sie **Suchmaschinen die Indexierung dieser Statusseite erlauben** aus, solange eine Seite nur intern ist oder noch eingerichtet wird, damit eine halb fertige Seite nicht für Ihren Markennamen gelistet wird.

## Verfügbarkeitsprozentsatz und Ausfallzeit-Status

Beide stehen in der Zeile **Verfügbarkeitsverlauf** der Karte **Was Ihre Statusseite zeigt** unter **Statusseiten → Ihre Seite → Erweitert → Einstellungen** (`{id}/settings`). Es gibt keine Schaltfläche **Bearbeiten**: Jede Einstellung speichert in dem Moment, in dem Sie sie ändern.

- **Gesamtprozentsatz der Verfügbarkeit anzeigen** – ein Schalter, standardmäßig aus. Solange er an ist, wählt **Genauigkeit** daneben, wie viele Nachkommastellen der Prozentsatz zeigt: `99%`, `99.9%`, `99.99%` (der Standard) oder `99.999%`. In OneUptime Cloud braucht das Einschalten des Prozentsatzes den Tarif **Scale**; seine Genauigkeit lässt sich in jedem Tarif ändern.
- **Zählt als Ausfallzeit** – die Monitorstatus, als farbige Chips, deren Zeit auf dieser Seite gegen die Verfügbarkeit zählt. Hier entscheiden Sie zum Beispiel, ob ein eingeschränkter Status gegen die Verfügbarkeit zählt. Mindestens ein Status bleibt gewählt.

Sie waren früher zwei eigene Karten, **Gesamtprozentsatz der Verfügbarkeit** und **Ausfallzeit-Monitorstatus**, jede hinter einer Schaltfläche **Bearbeiten**. Den Rest der Karte erklärt [Statusseiten – Übersicht](/docs/status-pages/index#auswählen-was-auf-der-seite-erscheint).

## Eigenes HTML, CSS und JavaScript

**Statusseiten → Ihre Seite → Branding → HTML, CSS und JavaScript** (`{id}/custom-code`) hat vier Karten, jede für sich bearbeitet und in einer Spalte der Statusseite gespeichert:

| Karte | Spalte | Was sie enthält |
| ---- | ------ | ------------- |
| **Header-HTML** | `headerHTML` | HTML, das statt des Headers der Seite angezeigt wird, also statt Logo und Header-Links (Platzhalter `Insert Custom HTML here.`). |
| **Footer-HTML** | `footerHTML` | HTML, das statt der Fußzeile der Seite angezeigt wird, samt ihren Links und den Umschaltern für Sprache und Design. |
| **Benutzerdefiniertes CSS** | `customCSS` | Stile für die ganze Seite (Platzhalter `Insert Custom CSS here.`). |
| **Benutzerdefiniertes JavaScript** | `customJavaScript` | Ein Skript, das die Seite ausführt (Platzhalter `Insert Custom JavaScript here.`). |

> [!IMPORTANT]
> Eigenes HTML, CSS und JavaScript werden nur auf einer verifizierten eigenen Domain ausgeliefert. Auf der Standardadresse `/status-page/:id` sind sie ausgeschaltet, weil diese Adresse den angemeldeten Origin von OneUptime teilt.

In OneUptime Cloud braucht das Hinzufügen oder Ändern eines davon den Tarif **Growth**. Leeren funktioniert in jedem Tarif, sodass eigener Code, den eine Testphase hinzugefügt hat, immer entfernt werden kann.

**Es gibt keine Auswahl für eine Markenfarbe.** Neben dem **Design**, das die Seite hell oder dunkel macht, sind die einzigen eingebauten Farbeinstellungen überhaupt **Standard-Balkenfarbe** und die Balkenfarbenregeln des Verlaufsdiagramms unter **Weitere Einstellungen** auf der Seite **Branding**. Schriften, Hintergrundfarben, Akzentfarben und Layoutanpassungen gehen alle über **Benutzerdefiniertes CSS**. Wenn Sie ein Feld „Markenfarbe“ gesucht haben, ist das die Antwort: Es gibt keines, und dieses Feld ist der Weg dazu.

**Eigener Code im dunklen Design.** Ihr eigenes CSS und HTML gilt in beiden Designs. Solange die Seite dunkel ist, hat ihr `<html>`-Element die Klasse `dark`; eine CSS-Regel, die mit `html.dark` beginnt, gestaltet also nur das dunkle Design: `html.dark .my-banner { background: #1e293b; }`. Eine Regel ohne das gilt in beiden; eine Hintergrund- oder Textfarbe, die Sie für die helle Seite setzen, bleibt also auch auf der dunklen: Prüfen Sie Ihr eigenes CSS in beiden Designs. Hat die Seite eigenes CSS oder eigenes HTML im Header oder in der Fußzeile, sagt die Karte **Design** das unter ihren Möglichkeiten.

> [!WARNING]
> Eigenes JavaScript läuft in den Browsern Ihrer Besucher, auf einer Seite, die man gerade dann öffnet, wenn man glaubt, dass etwas kaputt ist. Halten Sie es klein, hosten Sie, was es lädt, möglichst selbst, und testen Sie es, bevor Sie sich darauf verlassen.

## Eigene Domains

Standardmäßig ist eine Statusseite unter der Vorschau-URL auf ihrem Bildschirm **Übersicht** erreichbar. Um sie unter Ihren eigenen Hostnamen zu bringen, gehen Sie zu **Statusseiten → Ihre Seite → Branding → Benutzerdefinierte Domains** (`{id}/domains`).

Die Karte **Benutzerdefinierte Domains** sagt, was zu tun ist: Lassen Sie den CNAME-Eintrag jeder Domain auf den CNAME-Eintrag für Statusseiten Ihrer Installation zeigen, und OneUptime stellt das SSL-Zertifikat der Domain aus und erneuert es für Sie. Ist nichts eingerichtet, sagt die Tabelle **Noch keine benutzerdefinierten Domains**, mit **Benutzerdefinierte Domain hinzufügen** darunter. Die Tabelle hat zwei Spalten, **Domäne** und **Status**, und Filter für **Domäne**, **CNAME gültig** und **SSL bereitgestellt**.

Die Seite auf Ihre Domain zu bringen dauert drei Schritte, alle auf dieser Seite, und nur die ersten beiden sind Ihre:

1. **Die Domain hinzufügen**: Geben Sie die Adresse ein, die Leute öffnen werden, etwa `status.yourcompany.com`.
2. **Ihre DNS-Einträge hinzufügen** bei Ihrem DNS-Anbieter. Der Dialog **DNS-Einrichtung** zeigt sie: einen CNAME-Eintrag für die Adresse und, wenn das Projekt eine Domain zum ersten Mal verwendet, einen TXT-Eintrag, der zeigt, dass die Domain dem Projekt gehört.
3. **Das kostenlose SSL-Zertifikat wird automatisch ausgestellt**, sobald die Einträge gefunden sind. Es gibt keine Schaltfläche dafür.

```mermaid title="Von einer neuen eigenen Domain zu HTTPS"
flowchart TB
    A["Die Adresse eingeben"] --> B["DNS-Einrichtung zeigt die Einträge"]
    B --> C["Die Einträge beim DNS-Anbieter hinzufügen"]
    C --> D{"Einträge gefunden?"}
    D -->|"Noch nicht"| E["Jetzt prüfen sagt, was es gefunden hat"]
    E --> D
    D -->|"Ja"| F["Domain verifiziert"]
    F --> G["Kostenloses Zertifikat bei Let's Encrypt bestellt"]
    G --> H["Über HTTPS ausgeliefert, meist innerhalb von 15 Minuten"]
```

### Bevor Sie anfangen

- **Ihre Installation braucht einen CNAME-Eintrag für Statusseiten.** OneUptime Cloud hat einen. Setzen Sie ihn bei einer selbst gehosteten Installation auf einen Hostnamen, der auf Ihren OneUptime-Server zeigt (einen A-Eintrag), und sorgen Sie dafür, dass der Server auf den Ports 80 und 443 antwortet: Dort erreichen Besucher und Let's Encrypt jede benutzerdefinierte Domain. Ohne ihn sagen die Karte und der Dialog **DNS-Einrichtung** „Custom Domains not enabled for this OneUptime installation“, statt einen Eintrag zu zeigen.
- **Ein selbst gehosteter Server wird zuerst geprüft.** **Benutzerdefinierte Domain hinzufügen** und **DNS-Einrichtung** sagen unter „This server is not ready for custom domains yet“, was der Server noch braucht, bevor irgendeine benutzerdefinierte Domain funktionieren kann: ob die Einstellung für den CNAME-Eintrag gesetzt ist, ob ihr Hostname aufgelöst wird, ob er diese OneUptime-Installation auf Port 80 erreicht und Verbindungen auf Port 443 annimmt, und ob der Server kostenlose Zertifikate ausstellt. Jede Zeile sagt, was wo zu ändern ist. Die Prüfungen laufen auf dem Server selbst, daher müssen Leute außerhalb Ihres Netzwerks den Hostnamen über dieselben Ports erreichen.

:::tabs
@tab Docker Compose
```ini title="config.env"
STATUS_PAGE_CNAME_RECORD=oneuptime.yourcompany.com
```
@tab Kubernetes
```yaml title="values.yaml"
statusPage:
  cnameRecord: oneuptime.yourcompany.com
```
:::

### Die Domain hinzufügen

:::steps
#### Benutzerdefinierte Domain hinzufügen öffnen

Klicken Sie unter **Benutzerdefinierte Domains** auf **Benutzerdefinierte Domain hinzufügen**. Der Dialog fragt nach einer einzigen Sache.

#### Die Adresse eingeben

Geben Sie in **Domäne** (Platzhalter `status.example.com`) die ganze Adresse ein, die Leute öffnen werden, etwa `status.yourcompany.com`. Ein eingefügter Link funktioniert auch: Nur sein Hostname wird übernommen. Um die Stammdomain zu verwenden, geben Sie die Domain selbst ein.

#### Das kostenlose Zertifikat behalten oder ein eigenes hochladen

**Weitere Felder** ist eingeklappt, und sein Kopf sagt, welches Zertifikat die Domain verwenden wird: „Wir stellen ein kostenloses SSL-Zertifikat für diese Domain aus und erneuern es automatisch.“ Öffnen Sie es nur, um ein eigenes Zertifikat zu verwenden: Schalten Sie **Benutzerdefiniertes Zertifikat hochladen** ein und fügen Sie dann **Zertifikat** und **Privater Schlüssel des Zertifikats** im PEM-Format ein. Beide sind dann Pflicht. Der Schlüssel wird verschlüsselt gespeichert und nie wieder angezeigt. Ein Zertifikat und ein Schlüssel, die nicht zusammengehören, werden abgelehnt, mit dem Grund unter dem Feld, das nicht stimmt. Ebenso ein Zertifikat, das abgelaufen oder noch nicht gültig ist, und eines, dessen Namen die Domain nicht abdecken: Ein Wildcard-Zertifikat deckt die Namen eine Ebene unter seinem eigenen ab.

#### Weiter

Klicken Sie auf **Weiter**. Hat das Projekt die Domain, auf der die Adresse liegt, bereits verifiziert, wird die Domain hinzugefügt und ihre **DNS-Einrichtung** öffnet sich, mit dem hinzuzufügenden CNAME-Eintrag. Wenn nicht, fügt OneUptime diese Domain zu **Projekteinstellungen → Erweitert → Domänen** hinzu, und die **DNS-Einrichtung** öffnet sich mit beiden Einträgen, sodass Sie die Domain direkt dort verifizieren, ohne die Seite zu verlassen.
:::

Der vollständige Name einer Domain wird beim Hinzufügen festgelegt; **Bearbeiten** ändert daher nur ihr Zertifikat. Bei einer Domain, die Ihr eigenes Zertifikat ausliefert, ist **Privater Schlüssel des Zertifikats** im Dialog **Bearbeiten** leer: Lassen Sie das Feld leer, um den gespeicherten Schlüssel zu behalten, was für ein mit demselben Schlüssel erneuertes Zertifikat genügt, oder fügen Sie einen neuen Schlüssel ein. Bei einer Domain mit dem kostenlosen Zertifikat fragt das Einschalten von **Benutzerdefiniertes Zertifikat hochladen** nach dem Schlüssel. Um eine andere Adresse zu verwenden, fügen Sie diese hinzu und löschen die alte. Ein Name, den schon ein Dashboard oder ein Formular verwendet, in welchem Projekt auch immer, wird abgelehnt: Eine Domain zeigt eine Statusseite, ein Dashboard oder ein Formular.

Um eine Domain zum Projekt hinzuzufügen, brauchen Sie die Berechtigung, Projektdomains zu erstellen (**Create Domain**, oder Projektinhaber oder Projektadministrator), und um sie zu verifizieren, **Edit Domain**. Fehlen sie, sagt der Dialog, wer es tun kann.

### DNS-Einrichtung und Verifizierung

Der Dialog **DNS-Einrichtung** zeigt jeden Eintrag, der bei Ihrem DNS-Anbieter noch nötig ist, ein Feld pro Zeile, jedes mit einer Schaltfläche zum Kopieren:

| Eintrag | **Typ** | **Name** | **Wert** |
| ------ | -------- | -------- | --------- |
| Zeigt, dass die Domain dem Projekt gehört, bis sie verifiziert ist | `TXT` | Die Domain, zum Beispiel `yourcompany.com` | Ihr Verifizierungstext, `oneuptime-verification-…` |
| Lässt die Adresse auf OneUptime zeigen | `CNAME` | Die vollständige Adresse, zum Beispiel `status.yourcompany.com` | Der CNAME-Eintrag für Statusseiten Ihrer Installation |

Den TXT-Eintrag fügen Sie einmal pro Domain hinzu: Jede spätere Adresse darauf braucht nur ihren CNAME-Eintrag. Für eine Adresse unter der Domain liegen die beiden auf verschiedenen Namen, denn ein Name mit einem CNAME-Eintrag kann keinen anderen Eintrag haben; für die Stammdomain selbst liegt der ALIAS- oder CNAME-Flattening-Eintrag neben dem TXT-Eintrag.

> [!NOTE]
> Für eine Stammdomain, eine ohne Subdomain, fügt der Dialog einen Hinweis hinzu: Viele DNS-Anbieter erlauben dort keinen CNAME-Eintrag. Verwenden Sie stattdessen den ALIAS-, ANAME- oder CNAME-Flattening-Eintrag Ihres Anbieters mit demselben Wert.

Klicken Sie auf **Jetzt prüfen**, um die Einträge sofort nachzuschlagen. Es prüft zuerst den TXT-Eintrag, und sobald dieser gefunden ist, fügt es die Domain der Statusseite hinzu und prüft ihren CNAME-Eintrag. Jeder Eintrag zeigt dann seinen eigenen Status, **Gefunden**, **Falscher Wert**, **Noch nicht gefunden** oder **Konnte nicht geprüft werden**, und darunter, was OneUptime nachgeschlagen hat und was zurückkam, mit dem, was zu ändern ist:

- „Wir haben den CNAME-Eintrag von status.yourcompany.com nachgeschlagen und nichts erhalten.“ Der Eintrag ist noch nicht da oder noch nicht sichtbar: Ein neuer Eintrag kann eine Weile brauchen, bis er erscheint.
- „Wir haben den CNAME-Eintrag von status.yourcompany.com nachgeschlagen und other.example.net erhalten, aber oneuptime.yourcompany.com erwartet.“ Der Eintrag zeigt woandershin: Ändern Sie seinen Wert.
- „Wir haben den CNAME-Eintrag von status.yourcompany.com nachgeschlagen und nichts erhalten, aber der Name antwortet mit der Adresse 203.0.113.10.“ Der Name hat einen A-Eintrag, oder sein DNS-Anbieter leitet ihn über einen Proxy oder flacht ihn ab (die orange Wolke von Cloudflare tut das), was den CNAME-Eintrag vor allen verbirgt: Ersetzen Sie den A-Eintrag, oder stellen Sie den Namen auf DNS only.

OneUptime folgt der ganzen CNAME-Kette, daher zählt auch ein Eintrag, der auf einen eigenen Namen zeigt, der wiederum auf den Eintrag Ihrer Installation zeigt. Ebenso ein Name, dessen Anfragen OneUptime erreichen, auch wenn sein DNS-Anbieter den CNAME-Eintrag verbirgt.

Sobald der CNAME-Eintrag gefunden ist, sagt der Dialog „Ihr CNAME-Eintrag ist verifiziert.“ und was als Nächstes mit dem Zertifikat geschieht. Das kostenlose Zertifikat wird in diesem Moment bestellt. Erreichen Anfragen an die Adresse OneUptime trotzdem nicht, etwa weil ein Proxy vor einem selbst gehosteten Server die Adresse nicht weitergibt, sagt der Dialog das: Das Zertifikat kann erst ausgestellt werden, wenn sie es tun.

OneUptime prüft den CNAME-Eintrag jeder nicht verifizierten Domain und verifiziert Ihre, sobald er aktiv ist, ob Sie zurückkommen oder nicht: in der ersten Stunde nach dem Hinzufügen der Domain alle 15 Minuten, am ersten Tag stündlich, in den ersten 30 Tagen täglich und danach wöchentlich. Wenn Sie die Domain bearbeiten oder **Jetzt prüfen** keinen Eintrag findet, beginnt das von vorn. Bis eine Domain verifiziert ist und ihr Zertifikat bereitsteht, hat ihre Zeile eine Aktion **DNS-Einrichtung**, die denselben Dialog öffnet. Bei einer verifizierten Domain, deren Zertifikatsbestellung immer wieder fehlschlägt oder deren Zertifikat abgelaufen ist, bestellt **Jetzt prüfen** dort erneut und zeigt, warum die letzte Bestellung fehlgeschlagen ist. Es bestellt höchstens einmal pro Domain alle 15 Minuten; dazwischen versucht OneUptime es von selbst weiter.

### SSL-Zertifikate

Jede eigene Domain erhält ein kostenloses Zertifikat von Let's Encrypt, automatisch ausgestellt und erneuert. Es gibt nichts zu klicken:

- **Jetzt prüfen** bestellt das Zertifikat in dem Moment, in dem der Eintrag gefunden wird. Der Dialog sagt dann, dass das Zertifikat meist innerhalb von 15 Minuten aktiv ist.
- Verifiziert eine planmäßige Prüfung eine Domain, bestellt sie das Zertifikat der Domain in derselben Prüfung.
- Die Erneuerung erfolgt automatisch, lange bevor das Zertifikat abläuft. Antwortet Ihr DNS für einen Moment nicht, während ein Zertifikat erneuert wird, bleibt das Zertifikat in Gebrauch und wird bei einem späteren Versuch erneuert. Eine fehlgeschlagene DNS-Prüfung entfernt nie ein Zertifikat, das noch gültig ist.

Ein neues Zertifikat wird innerhalb von 15 Minuten nach seiner Ausstellung ausgeliefert, weil Zertifikate in diesem Takt auf die Server geschrieben werden, die für Ihre Domain antworten. Die Spalte Status sagt _meist_ innerhalb von 15 Minuten: Warten viele Domains zugleich, werden sie nach und nach abgearbeitet.

Jedes OneUptime-Zertifikat wird über ein gemeinsames Let's-Encrypt-Konto bestellt, und Let's Encrypt begrenzt, wie viele neue Bestellungen ein Konto in kurzer Zeit aufgeben darf und wie oft eine Bestellung für dieselbe Domain fehlschlagen darf. OneUptime hält alle seine Bestellungen – neue Domains, **Jetzt prüfen**, Neuausstellungen und Erneuerungen – gemeinsam innerhalb dieser Grenzen, und Erneuerungen haben immer Vorrang, sodass ein Schwall neuer Domains nie die Erneuerungen aufhält, die bestehende Domains online halten.

Schlägt eine Bestellung fehl, sagt die Spalte Status das, mit dem Grund in der Zeile darunter, und **Jetzt prüfen** in **DNS-Einrichtung** zeigt es ebenfalls. OneUptime versucht es von selbst weiter und wartet nach jedem Fehlschlag in Folge etwas länger, damit eine Domain, deren Bestellung immer wieder fehlschlägt, nicht die Bestellungen aufbraucht, die jede andere Domain braucht. Die üblichen Ursachen sind ein CAA-Eintrag Ihrer Domain, der `letsencrypt.org` nicht erlaubt, und, bei einer selbst gehosteten Installation, ein Server, den Let's Encrypt auf Port 80 nicht erreichen kann; bei einer selbst gehosteten Installation stehen die Details in den Worker-Logs. Sobald Sie die Ursache behoben haben, klicken Sie auf **Jetzt prüfen**, um sofort erneut zu bestellen. Es gibt höchstens eine Bestellung pro Domain alle 15 Minuten auf; ein Klick dazwischen zeigt, wie die letzte Bestellung verlaufen ist.

Haben Sie unter **Weitere Felder** ein eigenes Zertifikat hochgeladen, liefert OneUptime stattdessen dieses aus, innerhalb von 15 Minuten nach dem Speichern. Laden Sie seinen Ersatz vor dem Ablauf hoch, indem Sie die Domain bearbeiten.

Wenn eine Domain aus einem Grund, den nur Ihr Projekt beheben kann, bald nicht mehr über HTTPS erreichbar ist, erhalten die Projektinhaber eine E-Mail, die die Domain, den Grund, das Datum, ab dem sie nicht mehr funktioniert, und ihre Seite **Benutzerdefinierte Domains** nennt, und der Einrichtungsstatus des Projekts zeigt es oben an. Das ist ein kostenloses Zertifikat, dessen Erneuerung seit einem Tag fehlschlägt und das weniger als drei Wochen gültig bleibt, ein CNAME-Eintrag, der nicht mehr auf OneUptime zeigt, während das Zertifikat noch ausgeliefert wird, oder ein von Ihnen hochgeladenes Zertifikat, das innerhalb von 30 Tagen abläuft, und noch einmal innerhalb von 7. Jeder Fall wird einmal gemeldet, in höchstens einer E-Mail am Tag. Ein selbst gehosteter Server sendet keine solche E-Mail mit `CUSTOM_DOMAIN_CERTIFICATE_EMAILS=false` (`letsEncrypt.customDomainCertificateEmails: false` im Helm-Chart).

Eine selbst gehostete Installation stellt kostenlose Zertifikate aus, wenn sie einen Let's-Encrypt-Kontoschlüssel hat. Mit `PROVISION_SSL=true` (`ssl.provision` im Helm-Chart) erzeugt OneUptime einen und bewahrt ihn auf. Hinter einem eigenen Proxy bewirkt `CUSTOM_DOMAIN_CERTIFICATES=letsencrypt` (`letsEncrypt.enabled: true` im Helm-Chart) dasselbe: Benutzerdefinierte Domains müssen den Server dann selbst auf den Ports 80 und 443 erreichen. `LETS_ENCRYPT_ACCOUNT_KEY` (`letsEncrypt.accountKey` im Helm-Chart) setzt stattdessen einen eigenen Schlüssel. Ohne eine dieser Einstellungen stellt sie keine kostenlosen Zertifikate aus. Dort ist eine Domain erreichbar, sobald ihr CNAME-Eintrag verifiziert ist, und ihre Status-Spalte sagt das: Stellen Sie ihr HTTPS über Ihren eigenen Proxy oder Load Balancer bereit, oder laden Sie unter **Weitere Felder** ein Zertifikat hoch.

### Ein Zertifikat neu ausstellen

Die automatische Erneuerung deckt den Normalfall ab, aber manchmal wollen Sie sofort ein brandneues Zertifikat: einen privaten Schlüssel, den Sie lieber nicht behalten wollen, ein Zertifikat, mit dem Ihr eigener Scanner unzufrieden ist, oder eine Domain, die sich vorgelagert geändert hat. Sobald für eine Domain ein kostenloses Zertifikat bestellt wurde, zeigt ihre Zeile eine Aktion **SSL neu ausstellen**.

Ihr Dialog, **SSL-Zertifikat für diese Statusseite neu ausstellen**, bittet Let's Encrypt um ein frisches Zertifikat für die Domain und ersetzt damit das ausgelieferte. Ihre Statusseite bleibt währenddessen mit dem bestehenden Zertifikat online, und das neue Zertifikat wird innerhalb von 15 Minuten ausgeliefert. Klicken Sie auf **SSL-Zertifikat neu ausstellen**, um es zu bestellen.

> [!NOTE]
> Eine Domain kann nur einmal alle 24 Stunden neu ausgestellt werden. Let's Encrypt begrenzt, wie oft dieselbe Domain ausgestellt werden kann, und jedes OneUptime-Zertifikat wird über ein gemeinsames Konto bestellt, einschließlich der automatischen Erneuerungen, die die Seiten aller anderen online halten. Innerhalb dieses Zeitraums sagt der Dialog Ihnen, wie lange es noch dauert, statt zu bestellen. Wird gerade ein Zertifikat für die Domain bestellt oder sind die Let's-Encrypt-Bestellungen der Installation gerade aufgebraucht, sagt der Dialog das, nichts wird bestellt, und der Klick zählt nicht als Ihre Neuausstellung.

Die Aktion erscheint nicht bei einer Domain mit einem hochgeladenen Zertifikat: Es gibt kein Let's-Encrypt-Zertifikat neu auszustellen; laden Sie stattdessen ein neues hoch, indem Sie die Domain bearbeiten. Sie erscheint auch nicht, bevor das erste Zertifikat der Domain bestellt ist, was von selbst geschieht, sobald ihr CNAME-Eintrag verifiziert ist.

Dieselbe Schaltfläche, mit derselben 24-Stunden-Grenze, gibt es bei den eigenen Domains von Dashboards unter **Dashboards → Ihr Dashboard → Öffentlicher Link → Benutzerdefinierte Domains**, die genauso funktionieren wie die eigenen Domains von Statusseiten: siehe [Teilen & öffentliche Dashboards](/docs/dashboards/sharing#eigene-domains).

### Die Spalte Status der Domain lesen

Die Spalte **Status** sagt, wo jede Domain auf ihrem Weg zu HTTPS steht, in einem von zehn Zuständen. Ist eine Bestellung fehlgeschlagen, steht der Grund in der Zeile darunter.

| Was die Spalte Status sagt | Was es bedeutet |
| --------------------------- | ------------- |
| Warten auf DNS: Fügen Sie den CNAME-Eintrag hinzu. | Der CNAME-Eintrag ist noch nicht gefunden. Öffnen Sie **DNS-Einrichtung** für den Eintrag, fügen Sie ihn bei Ihrem DNS-Anbieter hinzu und klicken Sie dann auf **Jetzt prüfen** oder warten Sie auf die nächste planmäßige Prüfung. |
| Kostenloses Zertifikat wird ausgestellt, meist innerhalb von 15 Minuten. | Der Eintrag ist verifiziert, und das Zertifikat wird bestellt oder geschrieben. Nichts zu tun. |
| Kostenloses Zertifikat konnte noch nicht ausgestellt werden. Wir versuchen es weiter. | Der Eintrag ist verifiziert, aber die Bestellung seines Zertifikats ist fehlgeschlagen, aus dem Grund in der Zeile darunter. Beheben Sie die Ursache, öffnen Sie dann **DNS-Einrichtung** und klicken Sie auf **Jetzt prüfen**, um sofort erneut zu bestellen. |
| Zertifikat abgelaufen. Wir versuchen weiter, es zu erneuern. | Das Zertifikat der Domain ist abgelaufen, weil seine Erneuerungen fehlgeschlagen sind. Öffnen Sie **DNS-Einrichtung** und klicken Sie auf **Jetzt prüfen**, um es sofort zu erneuern und den Grund zu sehen. |
| Zertifikat ausgestellt, wird automatisch erneuert. | Fertig. Die Domain liefert ihr Zertifikat über HTTPS aus, und OneUptime erneuert es. |
| Zertifikat ausgestellt, aber die Erneuerung ist fehlgeschlagen. Wir versuchen es weiter. | Die Domain liefert noch ein gültiges Zertifikat aus, aber ihre letzte Erneuerung ist fehlgeschlagen, aus dem Grund in der Zeile darunter. OneUptime versucht es lange vor dem Ablauf des Zertifikats erneut. |
| Verwendet Ihr hochgeladenes Zertifikat. | Der Eintrag ist verifiziert, und die Domain wird mit dem Zertifikat ausgeliefert, das Sie hochgeladen haben. |
| Das hochgeladene Zertifikat läuft bald ab. Laden Sie ein erneuertes hoch. | Das von Ihnen hochgeladene Zertifikat läuft innerhalb von 30 Tagen ab, an dem Datum in der Zeile darunter. Bearbeiten Sie die Domain und fügen Sie vorher sein erneuertes Zertifikat ein. Der Einrichtungsstatus des Projekts zeigt das ebenfalls an. |
| Das hochgeladene Zertifikat ist abgelaufen. Laden Sie ein erneuertes hoch. | Das von Ihnen hochgeladene Zertifikat ist an dem Datum in der Zeile darunter abgelaufen, daher lehnen Browser die Domain ab. Bearbeiten Sie die Domain und fügen Sie sein erneuertes Zertifikat ein. |
| Verifiziert. Verwendet das HTTPS Ihres eigenen Proxys. | Bei einer selbst gehosteten Installation ohne Let's-Encrypt-Kontoschlüssel ist der Eintrag verifiziert und die Domain erreichbar. Ihr HTTPS übernimmt Ihr eigener Proxy, es sei denn, Sie laden ein Zertifikat hoch. |

:::details Eine Domain bleibt lange nach dem Hinzufügen des Eintrags auf „Warten auf DNS“
Öffnen Sie **DNS-Einrichtung** und klicken Sie auf **Jetzt prüfen**: Unter dem Eintrag steht, was OneUptime nachgeschlagen hat und was zurückkam. Prüfen Sie, dass der Name des Eintrags die vollständige Domain ist, etwa `status.yourcompany.com`, und dass sein Wert dem CNAME-Eintrag Ihrer Installation entspricht. Steht dort, dass der Name mit einer Adresse antwortet, hat der Name einen A-Eintrag oder wird von seinem DNS-Anbieter über einen Proxy geleitet: Ersetzen Sie den A-Eintrag, oder stellen Sie den Namen auf DNS only. Verwenden Sie bei einer Stammdomain einen ALIAS-, ANAME- oder geflachten CNAME-Eintrag.
:::

:::details Die Spalte Status sagt, dass kein kostenloses Zertifikat ausgestellt werden konnte
Die Spalte Status nennt den Grund von Let's Encrypt und was dagegen zu tun ist: oft ein CAA-Eintrag Ihrer Domain, der `letsencrypt.org` auslässt, oder bei einer selbst gehosteten Installation ein Server, der nicht auf Port 80 antwortet. Beheben Sie die Ursache und klicken Sie dann in **DNS-Einrichtung** auf **Jetzt prüfen**, um erneut zu bestellen.
:::

### Wer prüfen und neu ausstellen darf

**Jetzt prüfen**, das Bestellen des Zertifikats einer Domain und **SSL neu ausstellen** ändern die Domain und brauchen daher die Berechtigung, sie zu bearbeiten: **Edit Status Page Domain** oder eine Rolle, die sie enthält (Projektinhaber, Projektadministrator, Projektmitglied, Statusseiten-Administrator oder Statusseiten-Mitglied).

Wer die Domain nur lesen kann, etwa ein Betrachter oder ein Statusseiten-Betrachter, sieht trotzdem die Spalte **Status** und den hinzuzufügenden Eintrag in **DNS-Einrichtung**. Für ihn sind **Jetzt prüfen** und **SSL neu ausstellen** gesperrt und sagen, welche Berechtigung er braucht. OneUptime prüft jede Domain und bestellt ihr Zertifikat so oder so von selbst weiter.

Dasselbe gilt für API-Schlüssel. Ein Schlüssel, der Statusseiten-Domains nur lesen kann, kann `verify-cname`, `check-dns`, `order-ssl` oder `reissue-ssl` auf `/status-page-domain` nicht aufrufen. Geben Sie ihm **Read Status Page Domain** und **Edit Status Page Domain**, wenn er das braucht. Wird der Eintrag nicht gefunden, lehnt `verify-cname` ab und nennt, was es nachgeschlagen hat und was zurückkam, in den Worten, die **DNS-Einrichtung** zeigt; `check-dns` beantwortet so oder so jeden Eintrag, den es nachgeschlagen hat.

## Powered by OneUptime

Die Zeile „Powered by OneUptime“ ist keine Branding-Einstellung. Sie hat eine eigene Karte, **Powered by OneUptime**, eingeklappt unter **Weitere Einstellungen** unter der Karte **Was Ihre Statusseite zeigt** unter **Statusseiten → Ihre Seite → Erweitert → Einstellungen** (`{id}/settings`): **Branding "Powered By OneUptime" anzeigen**, standardmäßig an. Schalten Sie ihn aus, um die Zeile auszublenden; das wird sofort gespeichert. In OneUptime Cloud braucht das Ausblenden den Tarif **Scale**. Selbst gehostet gehört das Ausblenden zur Enterprise Edition: In der Community Edition zeigt jede Statusseite die Zeile.

## Nächste Schritte

:::cards
- [Statusseiten – Übersicht](/docs/status-pages/index): Was die Seite zeigt und wer sie sehen kann.
- [Statusseiten – Ressourcen & Gruppen](/docs/status-pages/resources-and-groups): Wählen, was Besucher auf der Seite tatsächlich sehen.
- [Abonnenten & Ankündigungen](/docs/status-pages/subscribers): Die E-Mails, die Ihr Logo tragen und auf Ihre Domain verlinken.
- [Öffentliche API](/docs/status-pages/public-api): Die Seite als JSON lesen, auch auf Ihrer eigenen Domain.
:::
