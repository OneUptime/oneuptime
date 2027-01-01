# SSO

Met single sign-on (SSO) melden de mensen in uw project zich bij OneUptime aan via de identiteitsprovider (IdP) van uw organisatie, met SAML 2.0 of OpenID Connect. U beheert toegang, wachtwoorden en meervoudige verificatie op één plek, en u kunt SSO voor iedereen in het project verplichten.

> [!NOTE]
> **Editie:** SSO, inclusief "Require SSO to sign in", maakt deel uit van elke editie van OneUptime: zelf gehoste installaties krijgen het in de Community Edition, zonder licentie. Op OneUptime Cloud is het beschikbaar vanaf het **Scale**-abonnement. Zie [Enterprise Edition](/docs/self-hosted/enterprise) voor wat elke editie bevat.

:::cards
- [Een SAML-provider instellen](#sso-instellen): Maak hem aan in OneUptime en geef uw IdP twee URL's.
- [Handleidingen per identiteitsprovider](#handleidingen-per-identiteitsprovider): Keycloak, Microsoft Entra ID en Okta, stap voor stap.
- [OpenID Connect](#openid-connect-oidc): Aanmelden via een OIDC-app.
- [SSO verplichten](#sso-verplichten-voor-uw-project): Maak SSO de enige weg het project in.
:::

## Zo werkt aanmelden met SAML

Een SAML-provider koppelt één project aan één applicatie in uw identiteitsprovider. Wie zich aanmeldt, kiest het project op de pagina **Inloggen met SSO** van OneUptime, meldt zich aan bij uw IdP en komt aangemeld terug.

```mermaid title="Aanmelden met SAML, stap voor stap"
sequenceDiagram
    actor U as Persoon
    participant O as OneUptime
    participant I as Identiteitsprovider
    U->>O: Inloggen met SSO,<br/>project kiezen
    O->>I: SAML-verzoek naar<br/>de aanmeldings-URL
    I->>U: Aanmeldpagina
    U->>I: Inloggegevens en MFA
    I->>O: Ondertekende assertion<br/>naar de Reply URL
    Note over O: Controleert de handtekening<br/>en de uitgever,<br/>leest het e-mailadres<br/>uit de Name ID
    O->>U: Aangemeld in het project
```

OneUptime leest maar een paar dingen uit de assertion die uw IdP stuurt:

| Uit de assertion | Wat OneUptime ermee doet |
| --- | --- |
| Handtekening | Controleert die met het **Openbaar certificaat** van de provider. Het antwoord moet ondertekend zijn en mag niet versleuteld zijn. |
| Issuer | Moet exact overeenkomen met de **Uitgever** van de provider. |
| Audience | Moet de **Identificatie (Entity ID)** van de provider zijn. Een antwoord dat uw IdP voor een andere applicatie heeft gemaakt, wordt geweigerd. |
| Recipient en Destination | Moeten de **Antwoord-URL** van de provider zijn, het adres waarnaar het antwoord is gestuurd. |
| `NotBefore` en `NotOnOrAfter` | Het antwoord wordt alleen aangenomen zolang die het toestaan, en uiterlijk 10 minuten nadat het is uitgegeven, met 3 minuten speling voor klokken die niet gelijklopen. |
| Name ID | Het e-mailadres van de persoon. Het moet een geldig e-mailadres zijn. |
| Naamattributen | De naam van de persoon, gebruikt wanneer OneUptime het account aanmaakt: een weergavenaam (`displayName`, of `http://schemas.microsoft.com/identity/claims/displayname`), of een voor- en achternaam (`firstName` en `lastName`, of de claims `givenname` en `surname` die Microsoft Entra ID standaard stuurt). Optioneel. |
| `http://schemas.microsoft.com/identity/claims/objectidentifier` | De object-ID van de persoon, die Microsoft Entra ID standaard stuurt. De eerste aanmelding via de provider koppelt het account eraan, en een latere aanmelding die het e-mailadres van het account noemt met een andere object-ID, wordt geweigerd. Optioneel. |

Met elk antwoord wordt maar één keer aangemeld. Wordt het opnieuw verstuurd, bijvoorbeeld doordat u na het aanmelden in de browser teruggaat, dan wordt het geweigerd: meld u opnieuw aan.

Wie zich voor het eerst aanmeldt, komt in de **Teams** van de provider, en die bepalen wat de persoon mag: zie [Rollen en teams voor SSO-gebruikers](#rollen-en-teams-voor-sso-gebruikers).

> [!NOTE]
> Op OneUptime Cloud meldt OneUptime iemand die zich voor het eerst met een SAML- of OIDC-provider van het project aanmeldt niet meteen aan, maar stuurt het een link per e-mail. De persoon opent die, bevestigt dat deze provider hem mag aanmelden, met zijn tweede stap als hij tweefactorauthenticatie gebruikt, en gaat verder met aanmelden. De link werkt één keer, gedurende 24 uur. Dit gebeurt één keer per provider, en opnieuw wanneer de uitgever, een URL, het certificaat, de client-ID of de e-mailclaim van de provider verandert, wanneer de persoon het wachtwoord via e-mail opnieuw instelt of tweefactorauthenticatie inschakelt, en als iemand het project verlaat en terugkomt. Iemand die u uitnodigt en wiens aanmelding door SSO wordt beheerd, krijgt zo'n mail niet, of die persoon nu al een OneUptime-account heeft of niet, tenzij die persoon tweefactorauthenticatie gebruikt: kiest die persoon op de pagina die de uitnodiging opent een van de providers van het project, dan wordt die direct aangemeld, omdat de link van de uitnodiging al heeft bewezen dat de mailbox van die persoon is. Zelf gehoste installaties melden mensen direct aan. Op OneUptime Cloud krijgt elke aanmelding die niet direct lukt dit zelfde antwoord, of het adres nu een account heeft of niet: wie nog geen account heeft, krijgt de mail ook, en het account wordt aangemaakt bij de bevestiging, terwijl een geblokkeerd account of een OneUptime-beheerder geen mail krijgt. Een zelf gehoste installatie weigert die twee in plaats daarvan met één melding. De enige uitzondering op OneUptime Cloud is iemand met tweefactorauthenticatie die een provider heeft bevestigd voordat OneUptime om de tweede stap vroeg: die persoon wordt meteen om een code gevraagd, één keer, en krijgt geen mail.

Op een zelf gehoste installatie die geen e-mail kan versturen, heeft niemand het adres bevestigd van een account dat met een wachtwoord is gemaakt; iemand anders kan het dus hebben ingesteld. Een aanmelding met de SSO van het project maakt niet duidelijk van wie het account is en verwijdert daarom niets. Dat wordt pas duidelijk bij de eerste aanmelding met de eigen [globale SSO](/docs/identity/global-sso) van de server, Google of Microsoft: OneUptime verwijdert dan het wachtwoord, de passkeys, de tweefactorauthenticatie en de gekoppelde MCP-clients van het account en meldt het overal elders af. Dat gebeurt niet zolang de hele server SSO vereist. Een account dat de SSO van het project heeft gemaakt, wordt op elke zelf gehoste installatie net zo behandeld; daar maakt ook een inloglink of een resetlink uit een e-mail het duidelijk.

Op OneUptime Cloud neemt iemand die via SSO bij het project komt een plaats in, net als iemand die u uitnodigt. Als uw abonnement een vast aantal plaatsen heeft en ze allemaal bezet zijn, kunnen nieuwe mensen pas via SSO deelnemen als er een plaats vrijkomt.

## SSO instellen

U hebt toestemming nodig om SSO-providers toe te voegen — **Projecteigenaar**, **Projectbeheerder** of **Create Project SSO** — en op OneUptime Cloud het **Scale**-abonnement. Voor de kant van uw identiteitsprovider, zie de [handleidingen per identiteitsprovider](#handleidingen-per-identiteitsprovider).

:::steps
1. **Naar de projectinstellingen gaan**

   - Open uw OneUptime-project
   - Ga naar **Projectinstellingen** > **Beveiliging** > **SSO**

2. **De SSO-configuratie aanmaken**

   - Klik op **SAML-provider toevoegen**
   - Voer een **Naam** in voor de SSO-configuratie (bijvoorbeeld "Keycloak SAML" of "Okta SAML")
   - Voer de **Aanmeldings-URL** van uw identiteitsprovider in
   - Voer de **Uitgever** (Entity ID) van uw identiteitsprovider in
   - Plak het **Openbaar certificaat** van uw identiteitsprovider
   - In de stap **Aanmelden** begint **Teams** met het ledenteam van uw project: wie zich voor het eerst aanmeldt, komt in deze teams. Alleen teams waarvoor u zelf iemand zou kunnen uitnodigen worden geaccepteerd: een team dat meer toegang geeft dan u hebt, wordt onder **Teams** genoemd
   - De rest staat al ingevuld onder **Meer velden**: de **Handtekeningmethode** (`RSA-SHA256`), de **Digest-methode** (`SHA256`) en een beschrijving ("Sign in with" en de naam). De twee methoden zijn alleen een notitie voor u: elk antwoord zegt zelf hoe het is ondertekend, en OneUptime controleert het met het certificaat

3. **De SSO-metadata van OneUptime ophalen**
   - Bij het opslaan opent het dialoogvenster **SSO-configuratie**. U opent het opnieuw met de knop **SSO-configuratie bekijken**
   - Kopieer de **Identificatie (Entity ID)**, zoals `https://oneuptime.com/<project-id>/<provider-id>` — die is nodig in de configuratie van uw IdP
   - Kopieer de **Antwoord-URL (Assertion Consumer Service-URL)**, zoals `https://oneuptime.com/identity/idp-login/<project-id>/<provider-id>` — die is nodig in de configuratie van uw IdP
   - Een nieuwe provider staat eerst uit. Zodra uw IdP deze twee waarden heeft, bewerkt u de provider en zet u **Ingeschakeld** aan

4. **De provider testen**
   - Open de link in de kaart **SSO-aanmeldlink** en kies de provider op de pagina die opent. U gaat naar de aanmeldpagina van uw identiteitsprovider en komt aangemeld terug in OneUptime
   - Zodra het werkt, kunt u voor het project [SSO verplichten](#sso-verplichten-voor-uw-project)
:::

## Handleidingen per identiteitsprovider

Kies uw identiteitsprovider. Elke handleiding haalt de waarden van de IdP op, maakt de provider aan in OneUptime en geeft de IdP vervolgens de **Identificatie (Entity ID)** en de **Antwoord-URL** van OneUptime.

:::tabs
@tab Keycloak
Keycloak is een veelgebruikte opensourceoplossing voor identiteits- en toegangsbeheer. U hebt een draaiende Keycloak-instantie met een realm nodig, en beheerderstoegang tot zowel Keycloak als OneUptime.

:::steps
1. **De waarden van uw realm verzamelen**

   - **Aanmeldings-URL**: `https://<your-keycloak-domain>/auth/realms/<your-realm>/protocol/saml`
   - **Uitgever**: `https://<your-keycloak-domain>/auth/realms/<your-realm>`
   - **Certificaat**: het ondertekeningscertificaat van de realm. Open `https://<your-keycloak-domain>/auth/realms/<your-realm>/protocol/saml/descriptor` en kopieer de waarde `X509Certificate`, of open **Realm settings** > **Keys** en klik bij de RS256-sleutel op **Certificate**

   Keycloak 17 en nieuwer serveren deze URL's zonder het voorvoegsel `/auth`. Zet het certificaat tussen zijn eigen regels, zo:

   ```text
   -----BEGIN CERTIFICATE-----
   MIICnzCCAYcCBgFyPZ8QFzANBgkqhkiG.......
   -----END CERTIFICATE-----
   ```

2. **De provider aanmaken in OneUptime**

   Ga naar **Projectinstellingen** > **Beveiliging** > **SSO**, klik op **SAML-provider toevoegen** en vul in:
   - **Naam**: een beschrijvende naam (bijvoorbeeld `my-project-oneuptime`)
   - **Aanmeldings-URL** en **Uitgever**: de waarden hierboven
   - **Openbaar certificaat**: het certificaat, tussen zijn eigen regels `BEGIN CERTIFICATE` en `END CERTIFICATE`
   - **Handtekeningmethode** en **Digest-methode**: al ingesteld onder **Meer velden** (`RSA-SHA256` en `SHA256`)

   Sla op en kopieer de **Identificatie (Entity ID)** en de **Antwoord-URL (Assertion Consumer Service-URL)** uit het dialoogvenster dat opent.

3. **De Keycloak-client aanmaken**

   Open in Keycloak **Clients** in uw realm en maak een client aan, of bewerk een bestaande:
   - **Client Protocol** (clienttype): `saml`
   - **Client ID**: de **Identificatie (Entity ID)** uit OneUptime
   - **Root URL** en **Valid Redirect URIs**: uw OneUptime-URL
   - **Assertion Consumer Service POST Binding URL**: de **Antwoord-URL (Assertion Consumer Service-URL)** uit OneUptime

4. **De clientinstellingen aanpassen**

   - Zet **Name ID Format** op `email` en schakel **Force Name ID Format** in, zodat Keycloak het e-mailadres altijd als Name ID stuurt
   - Zet op het tabblad **Keys** van de client **Client signature required** (onder **Signing keys config**) uit: OneUptime ondertekent zijn aanmeldverzoeken niet

5. **De provider inschakelen en testen**

   Bewerk in OneUptime de provider en zet **Ingeschakeld** aan, open daarna de link in de kaart **SSO-aanmeldlink** en kies de provider. U zou naar de aanmeldpagina van Keycloak moeten gaan en terug naar OneUptime.
:::
@tab Microsoft Entra ID
Microsoft Entra ID (voorheen Azure AD / Active Directory) is de cloudidentiteitsdienst van Microsoft. U hebt een tenant nodig die bedrijfsapplicaties met SAML-SSO ondersteunt, en beheerderstoegang tot zowel Entra ID als OneUptime. Staat OneUptime in de Microsoft Entra-applicatiegalerie, voeg de app dan op OneUptime Cloud van daaruit toe: die wordt geleverd met de claims die OneUptime leest en met de patronen van de URL's van OneUptime.

:::steps
1. **Een bedrijfsapplicatie aanmaken in Entra ID**

   - Meld u aan bij het [Microsoft Entra admin center](https://entra.microsoft.com)
   - Ga naar **Identity** > **Applications** > **Enterprise applications** en klik op **+ New application**
   - Vanuit de galerie: zoek naar OneUptime, selecteer de app en klik op **Create**
   - Anders: klik op **+ Create your own application**, voer een naam in (bijvoorbeeld "OneUptime"), selecteer **Integrate any other application you don't find in the gallery (Non-gallery)** en klik op **Create**

2. **De SAML-waarden van Entra ID kopiëren**

   - Ga in de applicatie naar **Single sign-on** en selecteer **SAML**
   - Download onder **SAML Certificates** het **Certificate (Base64)**, open het bestand in een teksteditor en kopieer de inhoud
   - Kopieer onder **Set up OneUptime** de **Login URL** en de **Microsoft Entra Identifier** (**Azure AD Identifier** in oudere tenants)

3. **De provider aanmaken in OneUptime**

   Ga naar **Projectinstellingen** > **Beveiliging** > **SSO**, klik op **SAML-provider toevoegen** en vul in:
   - **Naam**: een beschrijvende naam (bijvoorbeeld `Azure AD SAML`)
   - **Aanmeldings-URL**: de **Login URL**
   - **Uitgever**: de **Microsoft Entra Identifier**
   - **Openbaar certificaat**: het Base64-certificaat, inclusief de regels `BEGIN CERTIFICATE` en `END CERTIFICATE`
   - **Handtekeningmethode** en **Digest-methode**: al ingesteld onder **Meer velden** (`RSA-SHA256` en `SHA256`)

   Sla op en kopieer de **Identificatie (Entity ID)** en de **Antwoord-URL (Assertion Consumer Service-URL)** uit het dialoogvenster dat opent.

4. **Entra ID de URL's van OneUptime geven**

   Klik onder **Basic SAML Configuration** op **Edit** en stel in:
   - **Identifier (Entity ID)**: de **Identificatie (Entity ID)** uit OneUptime
   - **Reply URL (Assertion Consumer Service URL)**: de **Antwoord-URL** uit OneUptime

   Klik op **Save**.

5. **Het e-mailadres als Name ID versturen**

   Klik onder **Attributes & Claims** op **Edit**. Bij de applicatie uit de galerie is dit al ingesteld: controleer het.
   - Zet **Unique User Identifier (Name ID)** op het e-mailadres van de gebruiker: `user.mail`, of `user.userprincipalname` waar dat het e-mailadres is
   - Zet het **Name identifier format** op `Email address`
   - Behoud de standaardclaims van Entra ID: nieuwe accounts krijgen de naam van de persoon uit `givenname` en `surname`, en het account wordt gekoppeld aan de object-ID van de persoon, `objectidentifier`. Voeg eventueel een claim toe met de naam `http://schemas.microsoft.com/identity/claims/displayname` en het bronattribuut `user.displayname`, zodat nieuwe accounts in plaats daarvan de weergavenaam krijgen. OneUptime negeert de andere claims

6. **Gebruikers en groepen toewijzen**

   Klik onder **Users and groups** van de applicatie op **+ Add user/group**, selecteer de gebruikers en groepen die SSO-toegang krijgen en klik op **Assign**.

7. **De provider inschakelen en testen**

   Bewerk in OneUptime de provider en zet **Ingeschakeld** aan, open daarna de link in de kaart **SSO-aanmeldlink** en kies de provider. U zou naar de aanmeldpagina van Microsoft moeten gaan en terug naar OneUptime.
:::
@tab Okta
Okta is een veelgebruikt identiteitsplatform met SAML-SSO. U hebt een Okta-organisatie met beheerderstoegang nodig, en beheerderstoegang tot OneUptime. Staat OneUptime in het Okta Integration Network, voeg de app dan op OneUptime Cloud van daaruit toe: die meldt mensen aan vanaf de pagina **Inloggen met SSO** van OneUptime en vanaf hun Okta-dashboard, geeft ze bij hun eerste aanmelding een account en vraagt om twee ID's in plaats van de URL's van OneUptime.

:::steps
1. **OneUptime aan Okta toevoegen**

   - Ga in de Okta Admin Console naar **Applications** > **Applications**
   - Vanuit het Okta Integration Network: klik op **Browse App Catalog**, zoek naar OneUptime en klik op **Add Integration**. Okta vraagt om de **OneUptime Project ID** en de **OneUptime SSO Provider ID** voordat OneUptime ze kan tonen: voer voorlopig in beide `0` in; u vervangt ze in stap 4. Klik op **Done** en ga verder met stap 2
   - Anders: klik op **Create App Integration**, selecteer **SAML 2.0** en klik op **Next**, voer "OneUptime" in als **App name** en klik op **Next**
   - Okta vraagt om de URL's van OneUptime voordat het zijn eigen URL's toont. Voer voorlopig uw OneUptime-adres (bijvoorbeeld `https://oneuptime.com`) in als **Single sign-on URL** en als **Audience URI (SP Entity ID)**: beide vervangt u in stap 4
   - Zet **Name ID format** op `EmailAddress` en **Application username** op `Email`
   - Klik op **Next**, selecteer **I'm an Okta customer adding an internal app** en klik op **Finish**

2. **De SAML-waarden van Okta kopiëren**

   Zoek op het tabblad **Sign On** van de applicatie, onder **SAML Signing Certificates**, het actieve certificaat:
   - Klik op **Actions** > **View IdP metadata** en kopieer de **Aanmeldings-URL** (Identity Provider Single Sign-On URL) en de **Uitgever** (Identity Provider Issuer)
   - Klik op **Actions** > **Download certificate**, open het bestand `.cert` in een teksteditor en kopieer de inhoud

3. **De provider aanmaken in OneUptime**

   Ga naar **Projectinstellingen** > **Beveiliging** > **SSO**, klik op **SAML-provider toevoegen** en vul in:
   - **Naam**: een beschrijvende naam (bijvoorbeeld `Okta SAML`)
   - **Aanmeldings-URL** en **Uitgever**: de waarden van Okta
   - **Openbaar certificaat**: het certificaat, inclusief de regels `BEGIN CERTIFICATE` en `END CERTIFICATE`
   - **Handtekeningmethode** en **Digest-methode**: al ingesteld onder **Meer velden** (`RSA-SHA256` en `SHA256`)

   Sla op en kopieer de **Identificatie (Entity ID)** en de **Antwoord-URL (Assertion Consumer Service-URL)** uit het dialoogvenster dat opent.

4. **Okta de URL's van OneUptime geven**

   Klik voor de applicatie uit het Okta Integration Network op het tabblad **General** bij **App Settings** op **Edit** en stel in:
   - **OneUptime Project ID** en **OneUptime SSO Provider ID**: de twee ID's in de **Identificatie (Entity ID)** uit OneUptime, `https://oneuptime.com/<project-id>/<provider-id>`

   Klik op **Save** en controleer op het tabblad **Sign On** of **Application username format** op `Email` staat.

   Klik voor uw eigen applicatie op het tabblad **General** bij **SAML Settings** op **Edit** en daarna op **Next**, en stel in:
   - **Single sign-on URL**: de **Antwoord-URL (Assertion Consumer Service-URL)** uit OneUptime
   - **Audience URI (SP Entity ID)**: de **Identificatie (Entity ID)** uit OneUptime

   Voeg eventueel de attribute statements `firstName`, met de waarde `user.firstName`, en `lastName`, met de waarde `user.lastName`, toe, zodat nieuwe accounts de naam van de persoon krijgen. Klik op **Next** en daarna op **Finish**.

5. **Mensen toewijzen**

   Klik op het tabblad **Assignments** op **Assign** > **Assign to People** of **Assign to Groups**, selecteer wie SSO-toegang krijgt, klik bij elk op **Assign** en daarna op **Done**.

6. **De provider inschakelen en testen**

   Bewerk in OneUptime de provider en zet **Ingeschakeld** aan, open daarna de link in de kaart **SSO-aanmeldlink** en kies de provider. U zou naar de aanmeldpagina van Okta moeten gaan en terug naar OneUptime.
:::
@tab Andere
De SSO van OneUptime gebruikt SAML 2.0 en werkt met elke conforme identiteitsprovider:

:::steps
1. Haal de **Aanmeldings-URL** (het SSO-eindpunt), de **Uitgever** (de Entity ID) en het **Openbaar certificaat** (het X.509-ondertekeningscertificaat) van uw identiteitsprovider op. Toont uw IdP ze pas als er een applicatie bestaat, maak de applicatie dan aan met uw OneUptime-adres als tijdelijke URL's.
2. Maak in OneUptime de provider aan met die waarden en kopieer de **Identificatie (Entity ID)** en de **Antwoord-URL (Assertion Consumer Service-URL)** uit het dialoogvenster **SSO-configuratie** (of via **SSO-configuratie bekijken**).
3. Stel in de SAML-applicatie van uw identiteitsprovider de **Assertion Consumer Service URL / Reply URL** en de **Entity ID / Audience URI** in op de waarden van OneUptime, en het **Name ID Format** op e-mailadres.
4. De **Handtekeningmethode** (`RSA-SHA256`) en de **Digest-methode** (`SHA256`) staan al ingesteld onder **Meer velden**; ze zijn alleen een notitie voor u, want elk antwoord zegt zelf hoe het is ondertekend
5. Zet **Ingeschakeld** aan voor de provider en test hem met de link in de kaart **SSO-aanmeldlink**.
:::
:::

## OpenID Connect (OIDC)

Een project kan zich ook aanmelden via een OpenID Connect-provider, zoals Google Workspace, Okta, Microsoft Entra ID, Auth0 of Keycloak. U hebt toestemming nodig om OIDC-providers toe te voegen (**Projecteigenaar**, **Projectbeheerder** of **Create Project OIDC**) en op OneUptime Cloud het **Scale**-abonnement.

:::steps
1. Registreer bij uw identiteitsprovider een app (een OIDC-client) die de authorization code flow met PKCE mag gebruiken, en kopieer de **Uitgever-URL**, de **Client-ID** en het **Client-secret**.
2. Ga in OneUptime naar **Projectinstellingen** > **Beveiliging** > **SSO**. Klik onder de SAML-providers op **OIDC-provider toevoegen**.
3. Voer een **Naam** in (wat mensen op de aanmeldpagina zien), de **Uitgever-URL**, de **Client-ID** en het **Client-secret**. U kunt ook de discovery-URL van de provider in **Uitgever-URL** plakken.
4. In de stap **Aanmelden** begint **Teams** met het ledenteam van uw project: wie zich voor het eerst aanmeldt, komt in deze teams. De rest staat al ingevuld onder **Meer velden**: de **Discovery-URL** (de uitgever gevolgd door `/.well-known/openid-configuration`), de **Bereiken** (`openid email profile`), de claimnamen `email` en `name`, en een beschrijving ("Sign in with" en de naam). Wijzig ze alleen als uw provider dat vraagt. Alleen teams waarvoor u zelf iemand zou kunnen uitnodigen worden geaccepteerd: een team dat meer toegang geeft dan u hebt, wordt onder **Teams** genoemd.
5. Sla op. Het dialoogvenster **OIDC-configuratie** opent met de **Redirect URI**: voeg die toe aan de toegestane redirect-URI's van uw app. Een nieuwe provider staat eerst uit, dus bewerk hem daarna en zet **Ingeschakeld** aan.
6. Open de link in de kaart **SSO-aanmeldlink** en kies de provider, om u er via aan te melden voordat u voor het project SSO verplicht.
:::

## E-mailadressen die uw identiteitsprovider niet heeft geverifieerd

Een aanmelding via OpenID Connect vindt het OneUptime-account van de persoon aan de hand van het e-mailadres dat uw identiteitsprovider stuurt, en kan met dat adres een account aanmaken. Sommige providers laten mensen een adres op hun eigen account zetten zonder te bewijzen dat het van hen is, en zeggen dat in de standaardclaim `email_verified`. Daarom meldt OneUptime niemand aan met een adres waarvan uw provider zegt dat hij het niet heeft geverifieerd: iemand kan het adres van een ander op zijn account hebben gezet om zich als die persoon aan te melden.

| `email_verified` | De aanmelding |
| --- | --- |
| `true`, of `"true"` en `1` | Gaat door |
| Niet verstuurd, zoals bij Microsoft Entra ID en AD FS | Gaat door |
| `false`, of `"false"` en `0` | Wordt geweigerd |
| Iets anders, zoals `"yes"` | Wordt geweigerd: OneUptime kan het niet zeggen |

- De regel geldt voor elk account, op het web en in de mobiele app: een bestaand account, ook dat van een beheerder, en een account dat de aanmelding zou aanmaken. Een geweigerde aanmelding maakt geen account aan, voegt niemand toe aan een team, accepteert geen uitnodiging en verstuurt geen e-mail.
- OneUptime leest `email_verified` waar het adres vandaan kwam, het ID-token of het userinfo-endpoint, en alleen als het adres de claim `email` is. Een provider die is ingesteld om het adres in een andere claim te sturen, zoals `preferred_username` of `upn`, meldt mensen aan zoals voorheen, dus gebruik een claim die uw mensen niet zelf kunnen wijzigen.
- De persoon ziet "Your identity provider did not confirm your email address.", en wordt gevraagd het adres bij uw identiteitsprovider te verifiëren, of u te vragen het daar als geverifieerd te markeren, en zich dan opnieuw aan te melden. De mobiele app toont `provider_email_not_verified` met hetzelfde advies. Als een account het adres heeft, leggen de auditlogboeken van zijn projecten de poging vast als een mislukte aanmelding.
- SAML-providers lezen `email_verified` niet, en de OpenID Connect-providers van statuspagina's, dashboards en formulieren ook niet; die melden mensen aan als hun eigen privégebruikers.

Providers die de adressen verifiëren die ze sturen, zoals Google en Okta, melden mensen aan zoals voorheen. authentik en Keycloak kunnen een wijziging nodig hebben:

:::tabs
@tab authentik
authentik 2025.10 en later stuurt met zijn standaard scope-mapping voor `email` voor iedereen `email_verified` als `false`, dus via authentik meldt niemand zich aan tot u die mapping vervangt, zoals de handleiding van authentik [Verify email addresses](https://docs.goauthentik.io/add-secure-apps/providers/oauth2/verify-email-address/) beschrijft:

1. Klik in **Customization** > **Property Mappings** op **New Property Mapping**, kies **Scope Mapping** en klik op **Next**.
2. Geef de mapping een naam, zet **Scope name** op `email`, vul de **Expression** uit de handleiding in die past bij hoe de adressen van uw mensen worden geverifieerd, en klik op **Finish**.
3. Open de provider van uw applicatie, vervang in **Scopes** de standaardmapping voor `email` door de uwe en sla de provider op.

Stuur niet voor elk adres `true` zolang mensen hun eigen adres in authentik kunnen wijzigen: de mapping zou dan instaan voor elk adres dat iemand op zijn account zet. Versies vóór 2025.10 sturen voor elk adres `true`, dus laat mensen daar hun eigen adres niet wijzigen.
@tab Keycloak
Keycloak stuurt `email_verified` als `false` voor mensen van wie het het adres niet heeft geverifieerd: mensen die een beheerder heeft aangemaakt met **Email verified** uit, en mensen die zich hebben geregistreerd of hun adres hebben gewijzigd terwijl **Verify email** uit stond.

- Om ze het te laten verifiëren, zet u **Verify email** aan in **Realm settings** > **Login** > **Email settings**. Keycloak vraagt dan elk van hen bij de volgende aanmelding hun adres met een e-mail te verifiëren, dus de realm heeft een ingestelde mailserver nodig.
- Om zelf in te staan voor het adres van één persoon, zet u **Email verified** aan op diens pagina in Keycloak en klikt u op **Save**.
- Voor mensen uit LDAP of Active Directory zet u **Trust Email** aan in de **Advanced settings** van de provider in **User federation**. Keycloak markeert een adres dan als geverifieerd wanneer het de persoon importeert: zet **Email verified** aan voor de mensen die het eerder heeft geïmporteerd.
:::

## Ook afmelden bij de identiteitsprovider

Afmelden bij OneUptime laat iemand aangemeld bij de identiteitsprovider, dus op een gedeelde computer, zoals een NOC-scherm of een kiosk, komt de volgende persoon die op de aanmeldpagina de provider kiest binnen als degene die wegging. Zet bij een SAML- of OIDC-provider **Ook afmelden bij de identiteitsprovider** aan onder **Meer velden** om bij een afmelding bij OneUptime ook de sessie bij de provider te beëindigen. Het staat standaard uit: op een persoonlijke laptop zou het iemand ook afmelden bij elke andere app die de provider gebruikt. Het geldt voor mensen die zich na het aanzetten in een browser aanmelden; de mobiele app meldt alleen af bij OneUptime.

:::tabs
@tab SAML
Vul de afmeldings-URL van uw identiteitsprovider in als **Afmeldings-URL** van de provider, onder **Meer velden**: zonder kan de schakelaar niet aan. Geef uw identiteitsprovider daarna de **Single Logout-URL** uit het dialoogvenster **SSO-configuratie** en het certificaat waarmee OneUptime zijn afmeldverzoeken ondertekent, via **Ondertekeningscertificaat downloaden** in hetzelfde dialoogvenster.

| Identiteitsprovider | Afmeldings-URL | Waar de Single Logout-URL en het certificaat heen gaan |
| --- | --- | --- |
| Okta | **Identity Provider Single Logout URL**, onder **View SAML setup instructions** op het tabblad **Sign On** | Bewerk op het tabblad **General** de **SAML Settings**, klik op **Show Advanced Settings** en selecteer **Allow application to initiate Single Logout**. Zet **Single Logout URL** op de Single Logout-URL en **SP Issuer** op de identificatie (Entity ID), en upload het certificaat als **Signature Certificate**. |
| Microsoft Entra ID | **Logout URL**, onder **Set up OneUptime** | Zet in **Basic SAML Configuration** de **Logout Url (Optional)** op de Single Logout-URL. Entra ID heeft geen certificaat nodig. |
| Keycloak | Het SAML-eindpunt van de realm, hetzelfde als de aanmeldings-URL | Zet op het tabblad **Advanced** van de client de **Logout Service Redirect Binding URL** op de Single Logout-URL. Laat **Front channel logout** aan. Keycloak heeft geen certificaat nodig zolang **Client signature required** uit staat, zoals hierboven ingesteld. |

Na een afmelding daar stuurt de identiteitsprovider de browser terug naar de Single Logout-URL, die de aanmeldpagina opent of meldt dat de identiteitsprovider de afmelding niet heeft bevestigd. Meldt iemand zich af bij de identiteitsprovider, of bij een andere app die hem gebruikt, dan meldt een identiteitsprovider die zijn apps afmeldverzoeken stuurt, zoals Keycloak en Microsoft Entra ID, diegene ook af bij OneUptime. OneUptime neemt alleen een verzoek aan dat de identiteitsprovider heeft ondertekend.
@tab OpenID Connect
De browser gaat naar de afmelding van de provider zodra OneUptime hem heeft afgemeld, en de provider stuurt hem terug naar de aanmeldpagina van OneUptime. Registreer die pagina bij uw provider: het dialoogvenster **OIDC-configuratie** toont haar als omleidings-URI na afmelden, die providers een post-logout redirect URI noemen. Een provider waarvan het discovery-document geen `end_session_endpoint` noemt, zoals Google, kan het niet aanzetten.

| Identiteitsprovider | Waar u de omleidings-URI na afmelden registreert |
| --- | --- |
| Okta | Klik op het tabblad **General** van de app-integratie in **General Settings** op **Edit** en voeg haar toe aan **Sign-out redirect URIs**. |
| Microsoft Entra ID | Voeg haar in de app-registratie onder **Authentication** toe aan de **Redirect URIs** van het platform **Web**. De **Front-channel logout URL** is een andere instelling, die OneUptime niet gebruikt. |
| Auth0 | Voeg haar in de **Settings** van de applicatie toe aan **Allowed Logout URLs**. Een tenant die vóór 14 november 2023 is aangemaakt, moet ook **RP-Initiated Logout End Session Endpoint Discovery** aanzetten in zijn **Advanced**-instellingen, zodat zijn discovery-document een `end_session_endpoint` noemt. |
| Keycloak | Voeg haar in de instellingen van de client toe aan **Valid post logout redirect URIs** (Keycloak 19 en nieuwer). |

Een provider waar ze niet geregistreerd is, toont na een afmelding bij OneUptime zijn eigen foutpagina in plaats van iemand terug te sturen; bij OneUptime is diegene toch afgemeld.
:::

## Opnieuw aanmelden om te bevestigen dat u het bent

Voordat iemand wijzigt hoe hij zich aanmeldt of zijn account verwijdert, vraagt OneUptime hem [te bevestigen dat hij het is](/docs/introduction/your-account#bevestigen-dat-u-het-bent). Wie zich alleen via uw identiteitsprovider aanmeldt, zonder wachtwoord of passkey in OneUptime, bevestigt met **Opnieuw aanmelden**: OneUptime stuurt de persoon naar de provider en vraagt die hem opnieuw te laten aanmelden. Dat telt alleen als de provider zegt dat hij zich op dat moment of daarna heeft aangemeld, met een minuut speling voor de twee klokken. Een provider die hem meteen weer aanmeldt met een sessie die hij al heeft, of niet doorgeeft wanneer hij zich heeft aangemeld, bevestigt niets, en de persoon krijgt te horen dat hij u moet vragen dat te wijzigen.

:::tabs
@tab SAML
OneUptime stuurt `ForceAuthn="true"` en leest uit de `AuthnInstant` van de assertie wanneer de persoon zich heeft aangemeld.

| Identiteitsprovider | Wat in te stellen |
| --- | --- |
| Okta | Bewerk op het tabblad **General** de **SAML Settings**, klik op **Show Advanced Settings** en zet **Honor Force Authentication** op **Yes**. Staat het op **No**, dan negeert Okta het verzoek. OneUptime herinnert u hieraan naast een Okta-provider. |
| Microsoft Entra ID | Niets: Entra ID volgt het verzoek, en zijn `AuthnInstant` is wanneer de persoon zich heeft aangemeld. |
| Keycloak | Niets: Keycloak volgt het verzoek, al kunnen 26.8.2 en eerder het overslaan wanneer de aanmelding op de aanmeldpagina van Keycloak opnieuw wordt gestart, wat 26.8.3 en 27.0.0 oplossen. Zijn `AuthnInstant` is wanneer het antwoordt, niet wanneer de persoon zich heeft aangemeld, dus OneUptime kan niet controleren of Keycloak het opnieuw heeft gevraagd, en zegt dat naast de provider. Koppel Keycloak via OpenID Connect voor een controle die OneUptime zelf doet. |
| Google Workspace | Niets in te stellen. Google zegt niet of het het verzoek volgt. Zijn `AuthnInstant` is wanneer de persoon zich voor het laatst bij Google heeft aangemeld, dus wie nog bij Google is aangemeld, meldt zich eerst af bij Google. |
@tab OpenID Connect
OneUptime stuurt `prompt=login` en `max_age=0`, of alleen `prompt=login` naar Microsoft Entra ID, en leest uit de `auth_time` van het ID-token wanneer de persoon zich heeft aangemeld.

| Identiteitsprovider | Wat in te stellen |
| --- | --- |
| Okta | Niets: Okta volgt beide en stuurt altijd `auth_time`. |
| Microsoft Entra ID | Klik in de **Token configuration** van de app-registratie op **Add optional claim**, kies **ID** en voeg `auth_time` toe: Entra ID stuurt het alleen als optionele claim. Het volgt `prompt=login`. OneUptime stuurt het geen `max_age`, dat Microsoft niet documenteert en waardoor Entra ID volgens meldingen antwoordt met een ID-token dat al verlopen is. |
| Keycloak | Houd de clientscope `basic` op de client: die bevat `auth_time`. Keycloak 25 en later geven elke client deze scope. |
| Google Workspace | Zet **Session age claims** aan voor de OAuth-client, onder **Google Auth Platform** > **Settings** > **Advanced Settings**; de app moet gepubliceerd en geverifieerd zijn. Google accepteert geen van beide verzoeken, dus OneUptime vraagt in plaats daarvan om `auth_time`, en wie nog bij Google is aangemeld, meldt zich eerst af bij Google. |
:::

## Rollen en teams voor SSO-gebruikers

OneUptime neemt geen rollen of groepen over van uw identiteitsprovider. Wat iemand mag, volgt uit de teams waarin de persoon zit: een provider voegt nieuwkomers toe aan zijn **Teams**, en u beheert teams en hun machtigingen in OneUptime, zoals [Gebruikers, teams en machtigingen](/docs/permissions/index) beschrijft. Gebruik [SCIM](/docs/identity/scim) om het teamlidmaatschap gelijk te houden met uw identiteitsprovider. Elk team waar iemand bij het aanmelden lid van wordt, wordt vastgelegd op de pagina **Auditlogboeken** van dat team, als een wijziging van de persoon die zich aanmeldde.

De teams van een provider bepalen wat mensen die zich ermee aanmelden mogen, daarom wordt een provider alleen opgeslagen met teams waarvoor degene die hem opslaat iemand zou kunnen uitnodigen. Elke keer opslaan controleert ze opnieuw: een provider waarvan de teams meer toegang geven dan u hebt, kan alleen worden gewijzigd door iemand wiens toegang ze dekt, zoals een Projecteigenaar. Providers die vóór deze controle zijn opgeslagen, blijven mensen in hun teams aanmelden. Wie een provider mag bewerken, kan hem altijd uitzetten, zodat hij meteen kan worden gestopt.

## Domeinen

**Inloggen met SSO** vraagt om een e-mailadres en biedt de providers aan die het domein van dat adres bedienen. Het leest geen account: een adres met een account in uw project en een adres zonder account krijgen hetzelfde antwoord, dus de pagina zegt niets over wie een account heeft. Om daar aangeboden te worden, noemt een provider de domeinen die hij bedient:

1. Voeg uw domein toe onder **Projectinstellingen** > **Geavanceerd** > **Domeinen**, klik in de rij ervan op **Domein verifiëren** en voeg het getoonde TXT-record toe aan de DNS van het domein. Zodra het record is gevonden, is het domein geverifieerd.
2. Bewerk de provider en kies het domein onder **Domeinen** bij de stap **Aanmelden**. Alleen de geverifieerde domeinen van het project worden vermeld.

**Inloggen met SSO** biedt de provider daarna aan elk adres in dat domein aan, wie het ook typt. Het domein moet precies overeenkomen: `acme.com` dekt `eu.acme.com` niet, dus voeg elk domein toe waarmee mensen zich aanmelden.

Providers die zijn ingesteld voordat er domeinen waren, kregen bij de upgrade van OneUptime de geverifieerde domeinen van hun project: elk domein dat het project had geverifieerd, tenzij een ander project het ook had geverifieerd. Kies zo'n domein zelf als het van u is. Een domein dat is toegevoegd maar nooit geverifieerd, is aan geen enkele provider gegeven.

Een provider die geen geverifieerd domein vermeldt, wordt daar aan niemand aangeboden. Zijn kolom **Domeinen** toont **Geen geverifieerd domein**, en een melding boven uw providers noemt hem en zegt wat u moet doen. Zolang het project geen geverifieerd domein heeft, opent **Een domein verifiëren** in de melding **Domeinen**.

Iemand van wie het e-mailadres op een ander domein staat, zoals een externe medewerker, vindt daar ook geen provider. Deel de SSO-aanmeldlink van uw project met die persoon: kopieer hem uit de kaart **SSO-aanmeldlink** onder uw providers. Hij toont de providers van het project en vraagt om geen e-mailadres, dus hij zegt niets over wie een account heeft. Een aanmelding die bij uw identiteitsprovider begint, werkt ook, op welk domein dan ook.

## SSO verplichten voor uw project

Een ingestelde provider houdt niemand tegen om zich met een wachtwoord aan te melden. Om SSO de enige weg het project in te maken, gebruikt u de schakelaar **SSO vereisen om aan te melden** onder **Projectinstellingen** > **Beveiliging** > **SSO**, onder uw providers:

:::steps
1. Test eerst uw provider met de link in de kaart **SSO-aanmeldlink**.
2. Zet **SSO vereisen om aan te melden** aan. OneUptime vraagt eerst om bevestiging: vanaf dan moet iedereen in het project, uzelf inbegrepen, zich met SSO aanmelden om het te openen, en wie met een wachtwoord is aangemeld, is buitengesloten van het project tot hij zich met SSO aanmeldt.
3. Klik op **SSO vereisen** om te bevestigen. De schakelaar slaat direct op; er is geen aparte knop om op te slaan.
:::

Om **SSO vereisen om aan te melden** aan te zetten, is een provider nodig die mensen in het project aanmeldt: een eigen SAML- of OIDC-provider die aanstaat, of een globale provider die aanstaat en mensen in het project aanmeldt. Zonder zo'n provider weigert OneUptime en vraagt het u eerst een provider voor het project in te schakelen en te testen. Kiest u een provider die het project verplicht, dan moet het een van die zijn, en hetzelfde wordt gevraagd als u later een andere provider verplicht.

Een opslag die **SSO vereisen om aan te melden** als ingeschakeld verstuurt terwijl het al aanstaat, of de provider noemt die het project al verplicht, wordt op dezelfde manier gecontroleerd — de API, Terraform en andere tools sturen vaak bij elke opslag alle instellingen mee. Zolang het project dus geen provider heeft die mensen aanmeldt, of de verplichte provider sindsdien is uitgezet, wordt zo'n opslag met dezelfde woorden geweigerd, wat er verder ook verandert: zet eerst een provider aan, verplicht een andere of zet **SSO vereisen om aan te melden** uit.

Voor een nieuw project geldt dezelfde regel. Het heeft nog geen eigen provider, dus het aanmaken met **SSO vereisen om aan te melden** al aan — dat kan alleen een master-admin — vereist een globale provider die aanstaat en mensen in elk project aanmeldt, en zonder zo'n provider wordt het met dezelfde woorden geweigerd. Maak het project aan, stel de provider in en test hem, en zet daarna de schakelaar aan.

Zolang de hele server SSO verplicht (**Admin** > **Instellingen** > **Single sign-on** > **SSO vereisen om aan te melden**), vereist het aanmaken van elk project ook zo'n globale provider, anders zou niemand, ook niet degene die het aanmaakt, het project kunnen openen. Zonder zo'n provider wordt het aanmaken van een project geweigerd, en vraagt de melding een serverbeheerder er een aan te zetten. Master-admins kunnen nog steeds projecten aanmaken.

Het uitzetten van **SSO vereisen om aan te melden** slaat op zodra u de schakelaar omzet en laat leden direct weer met hun wachtwoord binnen — tenzij iemand hem op precies dat moment weer aanzet; dan kan een appserver tot een minuut nodig hebben om bij te werken. Projecteigenaren, Projectbeheerders en leden met de machtiging **Edit Project** kunnen hem wijzigen; anderen zien de schakelaar vergrendeld, met de machtiging die ze nodig zouden hebben.

> [!NOTE]
> Op OneUptime Cloud vereist het verplichten van SSO het **Scale**-abonnement, en uitzetten werkt op elk abonnement. Onder Scale toont **Projectinstellingen** > **Beveiliging** > **SSO** het upgrade-aanbod van het abonnement; een project dat na een Scale-proefperiode nog SSO verplicht, vindt daar onder het aanbod ook **SSO vereisen om aan te melden**, zodat het kan worden uitgezet. Opnieuw aanzetten vereist **Scale**.

### De aanmelding van uw leden beheren met SSO

SSO verplichten houdt de gegevens van uw project achter uw identiteitsprovider, maar uw leden kunnen in OneUptime nog steeds een wachtwoord, passkeys en tweefactorauthenticatie instellen, waar uw project nooit om vraagt. Zolang **SSO vereisen om aan te melden** aan staat, voorkomt een tweede schakelaar eronder, **Aanmelden beheren met SSO**, dat. Op OneUptime Cloud wordt toch om tweefactorauthenticatie gevraagd, één keer voor elke provider die hen aanmeldt.

Iemands aanmelding wordt door SSO beheerd als elk project waartoe diegene behoort, inclusief elk project waarvoor diegene is uitgenodigd, SSO vereist en **Aanmelden beheren met SSO** heeft ingeschakeld. Diegene kan dan geen wachtwoord, passkey, beveiligingssleutel, authenticator-app, back-upcodes of tweefactorauthenticatie instellen, **Wachtwoord vergeten?** mailt geen link, en het **Gebruikersprofiel** noemt de identiteitsprovider in plaats van die instellingen aan te bieden. Aan het aanmelden zelf verandert niets: een wachtwoord dat diegene al heeft, meldt diegene nog steeds aan bij OneUptime, en uw project vraagt zoals voorheen om SSO.

De regel wordt elke keer gecontroleerd, dus:

- **Iemand in een project dat het aanmelden niet beheert**: zodra diegene lid is van, of uitgenodigd is voor, een project dat geen SSO vereist of **Aanmelden beheren met SSO** niet heeft ingeschakeld, krijgt diegene de instellingen terug, en het **Gebruikersprofiel** noemt dat project als de reden. Na het verlaten ervan wordt het aanmelden weer beheerd. Een account kan bij veel organisaties horen, dus beslist een organisatie nooit over de projecten van een andere.
- **Projecten met verschillende providers**: iemand in twee projecten die allebei het aanmelden beheren, elk met een eigen identiteitsprovider, wordt beheerd, en het profiel noemt beide providers.
- **Master-admins** houden altijd hun eigen instellingen, met één uitzondering: wie op een zelf gehoste installatie die geen e-mail kan versturen pas na de registratie master-admin is geworden, raakt ze kwijt bij de eerste aanmelding met globale SSO en stelt dan het best een nieuw wachtwoord in.
- **Wat mensen eerder hebben ingesteld**, blijft bewaard, ongebruikt door uw project, totdat het wordt gewist: door de Projecteigenaren (zie hieronder), of door een serverbeheerder op de pagina **Authenticatie** van de persoon in het Admin Dashboard, met **Aanmeldinstellingen wissen**. Op een zelf gehoste installatie die geen e-mail kan versturen, verwijdert de eerste aanmelding van de persoon met globale SSO, Google of Microsoft het ook. Op OneUptime Cloud wordt toch om de tweede stap gevraagd, één keer voor elke provider die hen aanmeldt: wie geen code meer heeft, vraagt een Projecteigenaar om de instellingen te wissen, of schrijft naar support@oneuptime.com.

**Aanmelden beheren met SSO** slaat op zodra u de schakelaar omzet, verwijdert niets, en uitzetten geeft iedereen meteen de instellingen terug. Wie **SSO vereisen om aan te melden** kan wijzigen, kan ook deze schakelaar wijzigen, op dezelfde abonnementen. Staat **SSO vereisen om aan te melden** uit, dan is hij verborgen en verandert hij niets.

### Wissen wat uw leden eerder hebben opgeslagen

Zolang **Aanmelden beheren met SSO** is ingeschakeld, zien de Projecteigenaren eronder hoeveel van de leden van uw project nog een wachtwoord of tweefactorauthenticatie in OneUptime hebben opgeslagen. **Aanmeldinstellingen wissen** verwijdert, na een bevestiging, hun wachtwoorden met eventuele reset- of aanmeldlinks, passkeys, beveiligingssleutels, authenticator-apps en back-upcodes, zet tweefactorauthenticatie uit en beëindigt de sessies waarin ze zonder SSO zijn aangemeld. Het kan niet ongedaan worden gemaakt.

Een account kan bij veel organisaties horen, dus u kunt alleen de instellingen wissen van de mensen voor wie uw organisatie verantwoordelijk is. Uw organisatie is de projecten waarvan u eigenaar bent: iemands instellingen worden alleen gewist als elk project waartoe diegene behoort, inclusief elk project waarvoor diegene is uitgenodigd, een project is waarvan u **Projecteigenaar** bent en dat **Aanmelden beheren met SSO** heeft ingeschakeld. Alle anderen houden hun instellingen:

- iemand die lid is van, of uitgenodigd is voor, een project waarvan u geen eigenaar bent, of een project dat het aanmelden niet met SSO beheert;
- iemand die alleen is uitgenodigd voor uw project en er nog geen lid van is geworden;
- master-admins, en uzelf: wijzig uw eigen instellingen in uw **Gebruikersprofiel**.

Om één persoon te wissen, opent u **Gebruikers**: de rij van elke persoon die u mag wissen toont **Aanmeldinstellingen opgeslagen**, en **Aanmeldinstellingen wissen** in het menu ervan wist alleen die van die persoon, volgens dezelfde regel, na een vraag die opsomt wat er verdwijnt.

Iedereen van wie de instellingen zijn gewist, krijgt een e-mail over wat er is verwijderd en dat diegene zich nu met SSO aanmeldt, en de auditlogboeken van uw projecten leggen vast dat u het wissen hebt gedaan. Alleen een **Projecteigenaar** kan wissen, aangemeld bij het dashboard: nooit met een API-sleutel. Wissen vraagt u eerst [te bevestigen dat u het bent](/docs/introduction/your-account#bevestigen-dat-u-het-bent).

## Een provider uitzetten of verwijderen

| Wat u wijzigt | Mensen die zich met de provider hebben aangemeld |
| --- | --- |
| Uitzetten of verwijderen | Melden zich bij hun volgende verzoek opnieuw met SSO aan, waar SSO verplicht is |
| Een nieuw certificaat of client-secret, andere URL's, een nieuwe naam of andere teams | Blijven aangemeld |
| Aanzetten | Kunnen zich er direct mee aanmelden |

Een SAML- of OIDC-provider uitzetten of verwijderen beëindigt de aanmeldingen die hij heeft gegeven. In een project dat SSO verplicht, zelf of omdat de hele server dat doet:

- Wie zich ermee heeft aangemeld, moet zich bij het volgende verzoek opnieuw met SSO aanmelden, en de geopende pagina's krijgen meteen geen live-updates meer.
- Een MCP-client die iemand na het aanmelden ermee heeft gekoppeld, werkt niet meer in het project. Koppel hem opnieuw na het aanmelden met SSO.
- De provider weer aanzetten brengt die aanmeldingen niet terug: mensen melden zich er opnieuw mee aan.

Al het andere aan een provider wijzigen laat iedereen aangemeld: een nieuw certificaat of client-secret, andere URL's, een nieuwe naam of andere teams. Hun aanmeldingen zijn gecontroleerd toen ze plaatsvonden, en de volgende aanmelding gebruikt de nieuwe instellingen.

Zolang het project SSO verplicht, houdt OneUptime een weg naar binnen open: u kunt de laatste provider waarmee mensen zich in het project kunnen aanmelden — globale providers die mensen in het project aanmelden meegeteld — of de provider die het project verplicht, niet uitzetten of verwijderen. Zet eerst **SSO vereisen om aan te melden** uit.

Een provider aanzetten laat mensen zich er direct mee aanmelden.

Als de hele server SSO verplicht (**Admin** > **Instellingen** > **Single sign-on** > **SSO vereisen om aan te melden**), houdt elk project op dezelfde manier een weg naar binnen, ook een project dat zelf geen SSO verplicht: zet er eerst een andere provider voor aan.

Voor globale providers geldt dezelfde regel: een wijziging aan een globale provider of aan zijn gekoppelde projecten die een project dat SSO verplicht zonder provider zou laten, wordt geweigerd en noemt het project. Zie [Globale SSO](/docs/identity/global-sso#een-provider-uitzetten-of-verwijderen).

Waar noch het project noch de server SSO verplicht, stopt het uitzetten van een provider nieuwe aanmeldingen ermee. Wie al is aangemeld, blijft aangemeld, net als mensen die zich met een wachtwoord hebben aangemeld.

## Providers onder het Scale-abonnement

Een SAML- of OIDC-provider die een project nog heeft, blijft mensen aanmelden nadat een Scale-proefperiode afloopt of het abonnement omlaag gaat. Daarom toont de pagina **SSO** onder Scale de providers van het project onder het upgrade-aanbod (**Nog ingestelde SAML-providers**, **Nog ingestelde OIDC-providers**):

- **Uitzetten** stopt een provider meteen. OneUptime vraagt eerst om bevestiging.
- **Verwijderen** haalt hem weg.

Een provider toevoegen, wijzigen of weer aanzetten vereist **Scale**. Wie wat mag, is hetzelfde als met Scale: een provider uitzetten vereist toestemming om hem te bewerken, verwijderen toestemming om hem te verwijderen.

Zolang het project nog SSO verplicht, toont de pagina **SSO** ook **SSO vereisen om aan te melden**: zet het uit voordat u de laatste provider uitzet. Tot dan kan de laatste provider waarmee mensen zich kunnen aanmelden niet worden uitgezet of verwijderd, zodat niemand uit het project wordt buitengesloten.

De pagina **Single Sign-On** van een statuspagina toont de eigen providers op dezelfde manier, op de tabbladen **SAML** en **OIDC**. Zolang de statuspagina nog SSO verplicht, tonen beide tabbladen ook **SSO vereisen om aan te melden**: zet het uit voordat u de providers uitzet, anders kunnen de privégebruikers zich helemaal niet meer aanmelden.

## Problemen oplossen

:::details "SSO Config not found"
De provider staat uit, of de link hoort bij een provider die niet meer bestaat. Een nieuwe provider staat eerst uit: bewerk hem en zet **Ingeschakeld** aan.
:::

:::details "No teams added."
De persoon zit nog niet in het project en de provider heeft geen **Teams** om hem aan toe te voegen. Bewerk de provider en kies minstens één team, zoals het ledenteam van uw project.
:::

:::details "Issuer URL does not match"
De issuer in de assertion van uw IdP is niet de **Uitgever** van de provider. Kopieer hem opnieuw uit uw IdP — de realm-URL van Keycloak, de **Microsoft Entra Identifier** of de Identity Provider Issuer van Okta — zodat beide exact overeenkomen.
:::

:::details "SAML Audience does not match"
Het antwoord is voor een andere applicatie gemaakt: de audience ervan is niet de **Identificatie (Entity ID)** van deze provider. Stel in uw IdP de entity ID van de applicatie in op de **Identificatie (Entity ID)** uit **SSO-configuratie bekijken**: de **Client ID** in Keycloak, de **Identifier (Entity ID)** in Entra ID, de **Audience URI (SP Entity ID)** in Okta. Een IdP die is ingesteld met alleen het adres van OneUptime als entity ID, zoals `https://oneuptime.com`, blijft werken.
:::

:::details "SAML Recipient does not match"
Het antwoord is voor een ander adres verstuurd: de recipient ervan is niet de **Antwoord-URL** van deze provider. Stel in uw IdP de reply URL van de applicatie in op de **Antwoord-URL (Assertion Consumer Service-URL)** uit **SSO-configuratie bekijken**: de **Assertion Consumer Service POST Binding URL** in Keycloak, de **Reply URL (Assertion Consumer Service URL)** in Entra ID, de **Single sign-on URL** in Okta. "SAML Destination does not match" heeft dezelfde oorzaak en dezelfde oplossing.
:::

:::details "SAML response has expired"
Het antwoord kwam later bij OneUptime aan dan uw IdP toestaat, of meer dan 10 minuten nadat het is uitgegeven: meld u opnieuw aan. Gebeurt het steeds weer, dan loopt de klok van uw IdP of van de OneUptime-server verkeerd; OneUptime staat toe dat ze 3 minuten uit elkaar liggen. "SAML response is not valid yet" is hetzelfde probleem andersom.
:::

:::details "SAML response was already used"
Met elk antwoord van uw IdP wordt maar één keer aangemeld. Na het aanmelden teruggaan in de browser, of de pagina herladen waarlangs uw IdP u stuurde, verstuurt hetzelfde antwoord opnieuw: meld u opnieuw aan, via OneUptime of via uw IdP.
:::

:::details "This account is linked to someone else."
Microsoft Entra ID heeft iemand aangemeld met het e-mailadres van een account dat via deze provider aan een andere object-ID is gekoppeld: iemand anders heeft het adres nu in Entra ID, of het Entra ID-account van de persoon is opnieuw aangemaakt. OneUptime weigert de aanmelding, zodat wie het adres hierna krijgt het account niet kan gebruiken. Is het account van deze persoon, verwijder hem dan uit het project en voeg hem opnieuw toe: bij zijn volgende aanmelding wordt het account aan zijn nieuwe object-ID gekoppeld.
:::

:::details "Your identity provider did not confirm your email address."
Uw OpenID Connect-provider stuurde `email_verified` als `false`, of als iets dat true noch false is, dus OneUptime heeft niemand aangemeld. Laat het adres verifiëren bij uw identiteitsprovider, of markeer het daar als geverifieerd, en meld u opnieuw aan. [E-mailadressen die uw identiteitsprovider niet heeft geverifieerd](#e-mailadressen-die-uw-identiteitsprovider-niet-heeft-geverifieerd) zegt wat u in authentik en Keycloak wijzigt.
:::

:::details Aanmelden mislukt met een handtekening- of certificaatfout
Plak het huidige ondertekeningscertificaat van de IdP in **Openbaar certificaat**, inclusief de regels `BEGIN CERTIFICATE` en `END CERTIFICATE`. Download voor Entra ID het **Base64**-certificaat, niet het ruwe; voor Okta het actieve ondertekeningscertificaat; voor Keycloak het certificaat van de juiste realm.
:::

:::details "Encrypted SAML Responses are not supported"
OneUptime ontsleutelt geen assertions. Zet de versleuteling van assertions voor de applicatie in uw IdP uit, zodat die een onversleutelde, ondertekende assertion stuurt.
:::

:::details "SAML response did not include a valid email address"
OneUptime leest het e-mailadres uit de Name ID. Zet de Name ID op het e-mailadres van de gebruiker: **Name ID Format** `email` met **Force Name ID Format** in Keycloak, de **Unique User Identifier (Name ID)** in Entra ID, of **Name ID format** `EmailAddress` en **Application username** `Email` in Okta. Het adres moet overeenkomen met het OneUptime-account van de persoon.
:::

:::details Entra ID: AADSTS700016
De **Identifier (Entity ID)** in Entra ID komt niet overeen met die van OneUptime. Kopieer hem opnieuw via **SSO-configuratie bekijken**; beide waarden moeten identiek zijn.
:::

:::details Okta: 404, of een audience die niet overeenkomt
De **Single sign-on URL** in Okta moet exact de **Antwoord-URL** van OneUptime zijn, en de **Audience URI** exact de **Identificatie (Entity ID)** van OneUptime. Controleer of beide de tijdelijke waarden hebben vervangen.
:::

:::details De gebruiker is niet aan de applicatie toegewezen
Entra ID en Okta melden alleen mensen aan die aan de applicatie zijn toegewezen. Wijs de gebruiker toe, of een groep waarin hij zit.
:::

:::details Keycloak: omleidingslus
Controleer of **Valid Redirect URIs** en **Assertion Consumer Service POST Binding URL** zijn ingesteld zoals hierboven, op de client in de juiste realm.
:::

## Volgende stappen

:::cards
- [Globale SSO](/docs/identity/global-sso): Eén identiteitsprovider voor elk project op een zelf gehoste instantie.
- [SCIM](/docs/identity/scim): Laat uw identiteitsprovider automatisch mensen toevoegen en verwijderen.
- [Gebruikers, teams en machtigingen](/docs/permissions/index): Wat de teams waarin nieuwkomers komen hun toestaan.
:::
