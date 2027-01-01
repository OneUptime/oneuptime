# Globales SSO

Mit Global SSO richtet ein **Instanzadministrator** (Master-Admin) von OneUptime einen SAML-2.0- oder OpenID-Connect-Identitätsanbieter (OIDC) **einmal** auf Instanzebene ein und verbindet ihn mit beliebigen Projekten auf dem Server. Statt dass jeder Projektinhaber einen eigenen Identitätsanbieter konfiguriert, richtet ein Master-Admin einen ein, der die ganze Instanz bedient.

> [!NOTE]
> Global SSO, einschließlich des instanzweiten Schalters "Require SSO to Sign In", ist Teil jeder OneUptime-Edition: Jede selbst gehostete Instanz hat es, auch die Community Edition, und es braucht keine Lizenz. Es gehört zur Instanzverwaltung und gilt daher nicht für OneUptime Cloud. Was jede Edition enthält, sehen Sie unter [Enterprise Edition](/docs/self-hosted/enterprise).

:::cards
- [Einen Anbieter einrichten](#global-sso-einrichten): Anlegen, Ihrem Identitätsanbieter die URLs von OneUptime geben und testen.
- [So melden sich Benutzer an](#so-melden-sich-benutzer-an): Nur bestehende Mitglieder oder Neue, die den zugewiesenen Projekten hinzugefügt werden.
- [SSO durchsetzen](#sso-durchsetzen): SSO für ein Projekt oder für die ganze Instanz und ihre Anmeldeseite verlangen.
- [Einen Anbieter ausschalten](#einen-anbieter-ausschalten-oder-löschen): Was endet und welche Änderungen OneUptime ablehnt.
:::

## Global SSO und Projekt-SSO im Vergleich

|                  | Projekt-SSO                                       | Global SSO                                          |
| ---------------- | ------------------------------------------------- | --------------------------------------------------- |
| Eingerichtet von | Projektinhaber oder Projektadministrator (Projekteinstellungen)   | Master-Admin der Instanz (Admin Dashboard)          |
| Reichweite       | Ein einzelnes Projekt                             | Die ganze Instanz – mit jedem Projekt verbindbar    |
| Ergebnis der Anmeldung | Zugriff auf dieses eine Projekt             | Zugriff auf jedes Projekt, das der Benutzer erreicht |

Für den eigenen Anbieter eines einzelnen Projekts siehe [SSO](/docs/identity/sso).

## Global SSO einrichten

:::steps
### Die Anbieterliste öffnen

Melden Sie sich als Master-Admin an und wählen Sie in Ihrem Benutzermenü **Admin-Dashboard**. Gehen Sie dann zu **Einstellungen** > **Single Sign-On**. Dort stehen die SAML-Anbieter der Instanz, darunter ihre OpenID-Connect-Anbieter und zuletzt die Karte **SSO erfordern**.

### Den Anbieter anlegen

:::tabs
@tab SAML
- Klicken Sie auf **SAML-Anbieter hinzufügen**.
- Geben Sie einen **Name**, die **Anmelde-URL** und den **Aussteller** Ihres Identitätsanbieters ein und fügen Sie das Zertifikat unter **Öffentliches Zertifikat** ein. Alles Weitere ist unter **Weitere Felder** ausgefüllt: die **Signaturmethode** (`RSA-SHA256`), die **Digest-Methode** (`SHA256`) und eine Beschreibung (`Sign in with` und der Name). Die beiden Methoden sind nur eine Notiz für Sie: Jede Antwort sagt selbst, wie sie signiert ist, und OneUptime prüft sie mit dem Zertifikat. Beim Speichern öffnet sich die Seite des Anbieters.
@tab OpenID Connect
- Klicken Sie auf **OIDC-Anbieter hinzufügen**.
- Geben Sie einen **Name**, die **Aussteller-URL** sowie die **Client-ID** und das **Client-Secret** der App ein, die Sie in Ihrem IdP registriert haben. Die Discovery-URL des IdP in **Aussteller-URL** einzufügen funktioniert auch. Alles Weitere ist unter **Weitere Felder** ausgefüllt: die **Discovery-URL** (der Aussteller, gefolgt von `/.well-known/openid-configuration`), die **Geltungsbereiche** (`openid email profile`), die Claim-Namen `email` und `name` sowie eine Beschreibung (`Sign in with` und der Name). Ändern Sie sie nur, wenn Ihr IdP es verlangt. Beim Speichern öffnet sich die Seite des Anbieters.
:::

### Die URLs von OneUptime in Ihren Identitätsanbieter kopieren

:::tabs
@tab SAML
Auf der Seite des Anbieters zeigt die Karte **URLs des Identitätsanbieters** die **ACS URL (Assertion Consumer Service / Reply URL)** und den **Issuer (Entity ID)**. Fügen Sie beide in Ihren Identitätsanbieter ein (Okta, Microsoft Entra ID, OneLogin, JumpCloud und andere).
@tab OpenID Connect
Auf der Seite des Anbieters zeigt die Karte **URL des Identitätsanbieters** die **Redirect URI (Callback URL)**. Fügen Sie sie den erlaubten Weiterleitungs-URIs Ihres Identitätsanbieters hinzu.
:::

### Den Anbieter einschalten

Ein neuer Anbieter ist zunächst ausgeschaltet. Klicken Sie auf der Seite des Anbieters auf **Konfiguration bearbeiten** und schalten Sie **Aktiviert** ein.

Einen globalen Anbieter einzuschalten nimmt ihn nur in die Single-Sign-On-Optionen der Anmeldeseite auf – es erzwingt nie SSO und sperrt niemanden aus. Sie können ihn also gefahrlos einschalten, testen und bei Bedarf wieder ausschalten. Solange die ganze Instanz SSO verlangt, bietet die Anmeldeseite allerdings nur die eingeschalteten Anbieter an: Testen Sie einen Anbieter, bevor Sie SSO verlangen.

### Den Anbieter testen

Mit dem Link in der Karte **Diesen SSO-Anbieter testen** (**Diesen OIDC-Anbieter testen** bei OpenID Connect) führen Sie eine vollständige Anmeldung über Ihren Identitätsanbieter durch. **Anmeldung testen** in der Zeile des Anbieters auf **Single Sign-On** startet dieselbe Anmeldung in einem neuen Tab. Sie müssen vorher keine Projekte zuweisen: Der Test meldet Sie in den Projekten an, zu denen Sie schon gehören. Der Anbieter muss eingeschaltet sein, damit der Link funktioniert.
:::

## So melden sich Benutzer an

Wie sich ein globaler Anbieter verhält, hängt davon ab, ob Sie ihm Projekte zuweisen:

```mermaid title="Was ein globaler Anbieter bei der Anmeldung tut"
flowchart TB
    S["Jemand meldet<br/>sich an"] --> A{"Projekte<br/>zugewiesen?"}
    A -->|"Nein"| K{"Hat ein Konto?"}
    K -->|"Nein"| R["Abgelehnt:<br/>zuerst einladen"]
    K -->|"Ja"| E["In den eigenen<br/>Projekten<br/>angemeldet"]
    A -->|"Ja"| D{"Neu, und<br/>Registrierung<br/>deaktiviert?"}
    D -->|"Ja"| R
    D -->|"Nein"| P["Zugewiesenen<br/>Projekten<br/>hinzugefügt,<br/>in denen die<br/>Person noch<br/>nicht ist"]
    P --> E
```

- **Keine Projekte zugewiesen (alle Projekte / zuerst einladen):** Benutzer können sich mit dem Anbieter anmelden und **jedes Projekt, in dem sie schon Mitglied sind**, erreichen. Neue Benutzer werden **nicht** automatisch angelegt – ein Benutzer muss zuerst in ein Projekt eingeladen werden. Nutzen Sie das für unternehmensweites SSO, wenn Mitgliedschaften anderswo verwaltet werden.

- **Projekte zugewiesen (automatische Bereitstellung):** Öffnen Sie den Anbieter und weisen Sie über die Tabelle **Verknüpfte Projekte** ein oder mehrere Projekte zu, jeweils mit einer Reihe von Standard-Teams. Benutzer, die sich anmelden, werden **automatisch bereitgestellt**, also in diese Projekte aufgenommen und den Standard-Teams hinzugefügt: Neue bei ihrer ersten Anmeldung und Personen, die schon ein Konto haben, etwa eines, das Sie von Hand angelegt haben, bei ihrer nächsten. Ein zugewiesenes Projekt beginnt mit seinem Mitglieder-Team; wählen Sie andere Teams, wenn neue Benutzer mit anderem Zugriff starten sollen. Ein zugewiesenes Projekt ohne Teams nimmt niemanden auf. Fügen Sie jeweils ein Projekt + Teams hinzu, um die Liste aufzubauen; um eine Zuweisung zu ändern, löschen Sie sie und fügen Sie sie erneut hinzu.

Wer bereits Mitglied eines zugewiesenen Projekts ist, behält dort seine Teams.

Zwei Fragen am Anbieter ändern das, eingeklappt unter **Weitere Felder**. Jede beginnt bei ihrer ersten Antwort:

| Frage | Antworten |
| --- | --- |
| **Personen ohne Konto** | **Erhalten bei der ersten Anmeldung ein Konto**: Sie treten den zugewiesenen Projekten bei; ist keines zugewiesen, müssen sie zuerst eingeladen werden. **Müssen zuerst eingeladen werden**: Personen müssen in ein Projekt eingeladen sein, bevor sie sich mit diesem Anbieter anmelden können, auch wenn Projekte zugewiesen sind. |
| **Wo diese Anmeldung als SSO zählt** | **Jedes Projekt**: Projekte, die SSO verlangen, akzeptieren eine Anmeldung mit diesem Anbieter. **Nur zugewiesene Projekte**: Die Anmeldung mit diesem Anbieter erfüllt die SSO-Pflicht nur in den ihm zugewiesenen Projekten, sodass bereits angemeldete Personen den Zugriff auf andere Projekte verlieren können. |

Mit **Jedes Projekt** erfüllt die Anmeldung mit dem Anbieter die SSO-Pflicht in jedem Projekt, zu dem die Person gehört, und zugewiesene Projekte bestimmen nur, wohin Neue kommen: Keine der beiden Antworten nimmt jemanden in ein Projekt auf. Solange kein Projekt mit Teams zugewiesen ist, steht auf der Seite des Anbieters unter **Personen ohne Konto**, dass sich neue Personen noch nicht anmelden können.

## E-Mail-Adressen, die Ihr Identitätsanbieter nicht verifiziert hat

Ein globaler OpenID-Connect-Anbieter findet das Konto, das er anmeldet, über die E-Mail-Adresse, die er sendet, wie der Anbieter eines Projekts, und die Konten von Master-Admins werden genauso gefunden. Deshalb meldet er niemanden mit einer Adresse an, die der Anbieter als nicht verifiziert ausweist, mit einem Claim `email_verified` von `false` oder von etwas, das weder true noch false ist. Sonst könnte jemand die Adresse eines Master-Admins in sein Konto beim Anbieter eintragen und sich als dieser bei der ganzen Instanz anmelden. Ein Anbieter, der `email_verified` als `true` oder gar nicht sendet, wie Microsoft Entra ID, meldet Personen wie bisher an.

Über authentik ab 2025.10 meldet sich niemand an, bis Sie dessen Scope-Zuordnung für `email` ändern, und über Keycloak niemand, dessen Adresse es nicht verifiziert hat. Was Sie dort ändern, was sich weiterhin anmeldet und was die Person sieht, steht auf der Seite [SSO](/docs/identity/sso#e-mail-adressen-die-ihr-identitätsanbieter-nicht-verifiziert-hat). Master-Admins mit Passwort können sich währenddessen damit anmelden, unter `/accounts/admin-login`, solange die ganze Instanz SSO verlangt.

## Auch beim Identitätsanbieter abmelden

Wer sich von OneUptime abmeldet, bleibt beim Identitätsanbieter angemeldet. An einem gemeinsam genutzten Computer kommt die nächste Person, die sich mit diesem Anbieter anmeldet, deshalb als die Person hinein, die gegangen ist. Klicken Sie bei einem SAML- oder OpenID-Connect-Anbieter auf **Konfiguration bearbeiten** und schalten Sie **Auch beim Identitätsanbieter abmelden** unter **Weitere Felder** ein: Eine Abmeldung von OneUptime beendet dann auch die Sitzung beim Anbieter, und der Anbieter schickt den Browser zu OneUptime zurück. Die Einstellung ist standardmäßig aus, da sie auf einem persönlichen Laptop die Person auch bei jeder anderen App abmelden würde, die den Anbieter nutzt.

:::tabs
@tab SAML
Tragen Sie die Abmelde-URL Ihres Identitätsanbieters als **Abmelde-URL** unter **Weitere Felder** ein: Ohne sie lässt sich der Schalter nicht einschalten. Geben Sie Ihrem Identitätsanbieter dann die **Single Logout URL**, die die Karte **URLs des Identitätsanbieters** zeigt, und das Zertifikat, mit dem OneUptime seine Abmeldeanfragen signiert, über **Signaturzertifikat herunterladen** auf derselben Karte. Meldet sich die Person beim Identitätsanbieter oder bei einer anderen App ab, die ihn nutzt, meldet ein Identitätsanbieter, der seinen Apps Abmeldeanfragen schickt, sie auch von OneUptime ab.
@tab OpenID Connect
Registrieren Sie die Weiterleitungs-URI nach der Abmeldung, die die Karte **URL des Identitätsanbieters** zeigt, bei Ihrem Anbieter als erlaubte Post-Logout-Redirect-URI. Ein Anbieter, dessen Discovery-Dokument keinen `end_session_endpoint` nennt, wie Google, kann sie nicht einschalten.
:::

Wo Okta, Microsoft Entra ID, Auth0 und Keycloak diese Einstellungen haben, steht auf der Seite [SSO](/docs/identity/sso).

## Erneut anmelden, um zu bestätigen, dass Sie es sind

Wer sich nur über einen globalen Anbieter anmeldet, bestätigt mit **Erneut anmelden**, dass er es ist, bevor er ändert, wie er sich anmeldet, oder sein Konto löscht: OneUptime schickt die Person mit `ForceAuthn="true"` für SAML oder `prompt=login` und `max_age=0` für OpenID Connect (an Microsoft Entra ID nur `prompt=login`) zurück zum Anbieter und zählt das nur, wenn der Anbieter in `AuthnInstant` oder `auth_time` sagt, dass sie sich zu diesem Zeitpunkt oder danach angemeldet hat. Wenn Sie einen globalen Anbieter hinzufügen, ändern oder löschen, werden Sie zuerst gebeten, [zu bestätigen, dass Sie es sind](/docs/introduction/your-account#bestätigen-dass-sie-es-sind).

Was Sie in Okta, Microsoft Entra ID, Keycloak und Google Workspace einstellen, steht auf der Seite [SSO](/docs/identity/sso#erneut-anmelden-um-zu-bestätigen-dass-sie-es-sind).

## SSO durchsetzen

Einen globalen Anbieter einzurichten zwingt niemanden, ihn zu nutzen; die Anmeldung mit Passwort funktioniert weiter. Auf einem Server, der keine E-Mails senden kann, entfernt die erste Anmeldung einer Person mit dem Anbieter allerdings das Passwort, die Passkeys, die Zwei-Faktor-Authentifizierung und die verbundenen MCP-Clients ihres Kontos und meldet es überall sonst ab, denn jemand anderes könnte sie eingerichtet haben. Dasselbe gilt für ein Konto, das das eigene SSO eines Projekts angelegt hat. Um SSO zu verlangen, schalten Sie die Anforderung für ein Projekt oder für die ganze Instanz ein:

- **Pro Projekt:** Ein Projekt kann SSO verlangen und optional einen *bestimmten* Anbieter (Projekt- oder globalen Anbieter). Ist zusätzlich **Anmeldung mit SSO verwalten** eingeschaltet, erhalten Personen, deren Projekte die Anmeldung alle so verwalten, in OneUptime kein Passwort, keinen Passkey und keine Zwei-Faktor-Authentifizierung. Siehe [SSO für Ihr Projekt verlangen](/docs/identity/sso#sso-für-ihr-projekt-verlangen).
- **Instanzweit:** Die Karte **SSO erfordern** unten auf **Admin** > **Einstellungen** > **Single Sign-On** hat einen Schalter **SSO für die Anmeldung erfordern**, der SSO für jeden Benutzer der Instanz erzwingt. Er fragt vor dem Einschalten nach einer Bestätigung und speichert, sobald Sie bestätigen. Master-Admins bleiben ausgenommen, damit sie nicht ausgesperrt werden können. Wer auf einem Server, der keine E-Mails senden kann, erst nach der Registrierung zum Master-Admin gemacht wurde, sollte nach der ersten Anmeldung mit dem Anbieter ein neues Passwort festlegen, denn sie entfernt das bisherige.

Solange die ganze Instanz SSO verlangt:

- Die Anmeldeseite bietet nur SSO an: eine Schaltfläche für jeden eingeschalteten globalen Anbieter, und kein Passwort, keinen Passkey, keinen per E-Mail gesendeten Link, keine Google- oder Microsoft-Anmeldung und keine Registrierung. Die Suche per E-Mail, die den eigenen Anbieter eines Projekts findet, bleibt nur, solange ein Projekt einen eigenen hat.
- OneUptime lehnt ein Passwort, einen Passkey, einen per E-Mail gesendeten Link, eine Google- oder Microsoft-Anmeldung und eine Registrierung mit "This server requires single sign-on (SSO). Sign in with SSO instead." ab. Nur das Passwort oder der Passkey eines Master-Admins meldet ihn weiterhin an. Ihr Konto erhalten Personen, indem sie sich mit SSO anmelden oder eingeladen werden.
- Personen, die keine Master-Admins sind, können kein Passwort, keinen Passkey, keinen Sicherheitsschlüssel, keine Authenticator-App, keine Backup-Codes und keine Zwei-Faktor-Authentifizierung einrichten, und das Zurücksetzen des Passworts schickt ihnen keinen Link. Das **Benutzerprofil** dieser Personen hat keinen Abschnitt **Sicherheit**, und seine **Übersicht** nennt die Anbieter, mit denen sie sich anmelden. Was sie vorher eingerichtet haben, bleibt gespeichert, aber ungenutzt, bis die Anforderung ausgeschaltet wird.
- Die Karte **SSO erfordern** zeigt, wie viele von ihnen noch ein Passwort oder eine Zwei-Faktor-Authentifizierung gespeichert haben, mit denen sie sich wieder anmelden würden, wenn SSO nicht mehr verlangt würde. **Anmeldeeinstellungen löschen** löscht nach einer Rückfrage ihre Passwörter, Passkeys, Sicherheitsschlüssel, Authenticator-Apps und Backup-Codes, schaltet die Zwei-Faktor-Authentifizierung aus und beendet die Sitzungen, in denen sie sich ohne SSO angemeldet haben. Das lässt sich nicht rückgängig machen, Master-Admins behalten ihre, die Projekte jeder Person halten es in ihren Audit-Protokollen fest, und jede Person erhält eine E-Mail darüber, was entfernt wurde und wie sie sich jetzt anmeldet. Vor dem Löschen werden Sie gebeten, [zu bestätigen, dass Sie es sind](/docs/introduction/your-account#bestätigen-dass-sie-es-sind).
- Auf der Seite **Authentifizierung** einer Person unter **Benutzer** tut **Anmeldeeinstellungen löschen** dasselbe für diese eine Person, und **Passwort festlegen** und **Passwort-Zurücksetzungslink senden** weisen darauf hin, dass ein Passwort sie nicht anmelden wird. Ihre eigenen Einstellungen können Sie dort nicht löschen, und beim Löschen der Einstellungen eines anderen Master-Admins müssen Sie bestätigen, dass er einer ist.
- Wer schon mit einem Passwort angemeldet ist, meldet sich mit SSO an, um ein Projekt zu öffnen. Dabei landet er auf der Single-Sign-On-Seite des Projekts, die die eigenen Anbieter des Projekts anbietet und die globalen Anbieter, die Personen in das Projekt anmelden. Die Karte **SSO erfordern** zeigt, wie viele Personen noch ohne SSO angemeldet sind, und **Diese Personen abmelden** beendet ihre Sitzungen sofort auf allen Geräten. Master-Administratoren bleiben angemeldet.
- Master-Admins melden sich mit ihrem Passwort unter `/accounts/admin-login` an; die Anmeldeseite verlinkt diese Adresse nicht. Die Karte **SSO erfordern** zeigt die vollständige Adresse unter dem Schalter als **Anmeldung für Master-Administratoren**: Bewahren Sie sie auf, um die Anforderung auszuschalten, falls Ihr Identitätsanbieter nicht mehr funktioniert.

Um **SSO für die Anmeldung erfordern** einzuschalten, braucht es einen SSO-Anbieter, der Personen anmeldet, damit niemand dadurch ausgesperrt wird:

- Für die ganze Instanz braucht jedes Projekt, das nicht selbst SSO verlangt, einen: einen eigenen SAML- oder OIDC-Anbieter, der eingeschaltet ist, oder einen globalen Anbieter, der eingeschaltet ist und Personen in das Projekt anmeldet. Solange ein Projekt keinen hat, wird das Einschalten abgelehnt, und die Meldung nennt die Projekte (oder, bei vielen, die ersten und wie viele es sind). Schalten Sie zuerst einen globalen Anbieter oder einen Anbieter in diesen Projekten ein. Ein Projekt, das einen bestimmten Anbieter verlangt, braucht genau diesen: Solange er ausgeschaltet oder gelöscht ist oder keine Personen in das Projekt anmeldet, nennt die Meldung das Projekt gesondert – schalten Sie zuerst diesen Anbieter ein oder verlangen Sie dort einen anderen.
- Für ein Projekt wird dasselbe für dieses Projekt geprüft und für den Anbieter, den es verlangt, falls es einen verlangt.
- Ein Speichern, das **SSO für die Anmeldung erfordern** als eingeschaltet sendet, obwohl es schon eingeschaltet ist – zusammen mit anderen Einstellungen oder über die API –, wird genauso geprüft, für die Instanz wie für ein Projekt, und ebenso eines, das den Anbieter nennt, den ein Projekt bereits verlangt.
- Für ein neues Projekt, das noch keinen eigenen Anbieter hat: Solange die Instanz SSO verlangt, braucht das Anlegen eines Projekts einen globalen Anbieter, der eingeschaltet ist und Personen in jedes Projekt anmeldet, sonst könnte niemand, auch nicht die Person, die es anlegt, es öffnen. Ohne ihn wird das Anlegen eines Projekts abgelehnt, und die Meldung bittet darum, dass ein Server-Admin einen einschaltet. Master-Admins können weiterhin Projekte anlegen. Ein Projekt, das mit bereits eingeschaltetem **SSO für die Anmeldung erfordern** angelegt wird, braucht dasselbe, egal wer es anlegt.

Das Ausschalten wird nie abgelehnt.

## Einen Anbieter ausschalten oder löschen

Einen globalen Anbieter auszuschalten, zu löschen oder auf seine zugewiesenen Projekte zu beschränken beendet die Anmeldungen, die er erteilt hat, überall dort, wo er keine Personen mehr anmeldet. Wo SSO verlangt wird, müssen sich Personen, die sich damit angemeldet haben, bei ihrer nächsten Anfrage erneut mit SSO anmelden, ihre geöffneten Seiten erhalten sofort keine Live-Updates mehr, und ein MCP-Client, den jemand nach einer Anmeldung damit verbunden hat, funktioniert im Projekt nicht mehr.

Den Anbieter wieder einzuschalten bringt diese Anmeldungen nicht zurück: Die Personen melden sich erneut damit an. Ein Anbieter, der beim Upgrade schon ausgeschaltet war, gilt als beim Upgrade ausgeschaltet.

Ein neues Zertifikat oder Client-Secret, andere URLs oder ein neuer Name lassen alle angemeldet.

### Jedes Projekt, das SSO verlangt, behält einen Weg hinein

Ein Projekt, das SSO verlangt – selbst oder weil die ganze Instanz es tut –, behält immer einen Anbieter, mit dem sich Personen dort anmelden können. Deshalb werden diese Änderungen abgelehnt, solange sie ein solches Projekt ganz ohne Anbieter ließen oder ihm den verlangten Anbieter nähmen:

- einen globalen Anbieter ausschalten, löschen oder auf seine zugewiesenen Projekte beschränken;
- bei einem auf seine zugewiesenen Projekte beschränkten Anbieter: das erste Projekt zuweisen (bis dahin meldet er Personen in jedem Projekt an), eine Zuweisung ausschalten, sie in ein anderes Projekt oder zu einem anderen Anbieter verschieben oder sie entfernen.

Die Meldung nennt die Projekte oder die ersten davon und wie viele es sind. Schalten Sie für sie zuerst einen anderen Anbieter ein, einen eigenen oder einen globalen, oder schalten Sie dort **SSO für die Anmeldung erfordern** aus. Ein Projekt, das genau diesen Anbieter verlangt, wird gesondert genannt: Verlangen Sie dort zuerst einen anderen Anbieter oder schalten Sie **SSO für die Anmeldung erfordern** aus.

Änderungen, mit denen ein Anbieter mehr Personen anmeldet – ihn oder eine Zuweisung einschalten, die Beschränkung aufheben –, werden nie abgelehnt. Sie erreichen alle App-Server sofort, so wie das Ausschalten von **SSO für die Anmeldung erfordern**: Personen können sich sofort mit dem Anbieter anmelden. Nur wenn im selben Moment eine andere Änderung am selben Anbieter gespeichert wird, kann ein App-Server bis zu einer Minute brauchen, um nachzuziehen.

Zwei Änderungen daran, wer sich anmelden kann, werden nacheinander geprüft. Wird im selben Moment eine andere gespeichert und dauert sie länger als üblich – das Einschalten von **SSO für die Anmeldung erfordern** für die ganze Instanz liest jedes Projekt –, wird eine Änderung mit "Another change to who can sign in with SSO is being saved. Try again in a moment." abgelehnt: Speichern Sie sie erneut. Ein Projekt, das in diesem Moment angelegt wird, wartet ebenfalls auf die Änderung, und wartet es zu lange, wird es mit "The server's SSO settings are being changed. Create the project again in a moment." abgelehnt.

## Fehlerbehebung

:::details "You must be invited to a project on this OneUptime instance before you can sign in with SSO"
Die Person hat noch kein OneUptime-Konto, und der Anbieter legt keines an: Entweder ist ihm kein Projekt mit Teams zugewiesen, oder **Personen ohne Konto** steht auf **Müssen zuerst eingeladen werden**. Laden Sie die Person in ein Projekt ein oder weisen Sie dem Anbieter ein Projekt mit den Teams zu, denen sie beitritt. Das Log des Servers sagt, welcher der beiden Gründe vorliegt, ohne die Person zu nennen.
:::

:::details "This SSO provider does not grant access to any project you are a member of"
**Wo diese Anmeldung als SSO zählt** steht auf **Nur zugewiesene Projekte**, und die Person ist in keinem dem Anbieter zugewiesenen Projekt Mitglied. Weisen Sie eines ihrer Projekte zu oder fügen Sie sie einem zugewiesenen Projekt hinzu.
:::

:::details "You are not a member of any project on this OneUptime instance"
Die Person hat ein Konto, gehört aber zu keinem Projekt, und der Anbieter hat nichts, wohin er sie aufnehmen könnte. Laden Sie sie in ein Projekt ein oder weisen Sie dem Anbieter ein Projekt mit Standard-Teams zu.
:::

:::details "Issuer URL does not match"
Bei einem SAML-Anbieter ist der Aussteller in der Antwort Ihres Identitätsanbieters nicht der **Aussteller**, der am Anbieter gespeichert ist. Kopieren Sie ihn erneut aus Ihrem Identitätsanbieter; beide müssen genau übereinstimmen.
:::

:::details "SAML Audience does not match"
Bei einem SAML-Anbieter ist die Audience der Antwort nicht die **Issuer (Entity ID)** des Anbieters; Ihr Identitätsanbieter hat sie für eine andere Anwendung erstellt. Setzen Sie in Ihrem Identitätsanbieter die Entity ID der Anwendung auf die **Issuer (Entity ID)** auf der Seite des Anbieters. "SAML Recipient does not match" und "SAML Destination does not match" bedeuten dasselbe für ihre Antwort-URL: Setzen Sie sie auf die **ACS URL (Assertion Consumer Service / Reply URL)**.
:::

:::details "SAML response was already used"
Jede Antwort Ihres Identitätsanbieters gilt für genau eine Anmeldung, und nur wenige Minuten nach ihrer Ausstellung: Danach wird sie mit "SAML response has expired" abgelehnt. Melden Sie sich erneut an. Laufen Antworten immer wieder ab, prüfen Sie die Uhren dieses Servers und Ihres Identitätsanbieters.
:::

:::details "Your identity provider did not confirm your email address."
Der OpenID-Connect-Anbieter hat `email_verified` als `false` gesendet oder als etwas, das weder true noch false ist, daher hat OneUptime niemanden angemeldet, auch keinen Master-Admin. Lassen Sie die Adresse bei Ihrem Identitätsanbieter verifizieren oder markieren Sie sie dort als verifiziert, und melden Sie sich erneut an. Siehe [E-Mail-Adressen, die Ihr Identitätsanbieter nicht verifiziert hat](#e-mail-adressen-die-ihr-identitätsanbieter-nicht-verifiziert-hat).
:::

:::details "This server requires single sign-on (SSO). Sign in with SSO instead."
Die ganze Instanz verlangt SSO, und dies war eine Anmeldung mit Passwort, Passkey, einem per E-Mail gesendeten Link, Google oder Microsoft oder eine Registrierung. Melden Sie sich stattdessen über eine der SSO-Schaltflächen der Anmeldeseite an. Ein Master-Admin meldet sich mit seinem Passwort unter `/accounts/admin-login` an; damit sich alle wieder mit Passwort anmelden können, schaltet er **SSO für die Anmeldung erfordern** auf **Single Sign-On** aus.
:::

## Nächste Schritte

:::cards
- [SSO](/docs/identity/sso): Den eigenen SAML- oder OIDC-Anbieter eines Projekts einrichten.
- [SCIM](/docs/identity/scim): Ihren Identitätsanbieter Personen automatisch hinzufügen und entfernen lassen.
- [Benutzer, Teams & Berechtigungen](/docs/permissions/index): Was die Teams, in die Neue kommen, ihnen erlauben.
- [Hilfe und Support](/docs/self-hosted/help-and-support): Personen, die eine Einladung brauchen, sagen, wen sie fragen.
:::
