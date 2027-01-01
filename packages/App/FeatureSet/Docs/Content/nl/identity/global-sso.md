# Globale SSO

Met globale SSO stelt een **instantiebeheerder** van OneUptime (master-admin) **één keer**, op instantieniveau, een SAML 2.0- of OpenID Connect-identiteitsprovider (OIDC) in en koppelt die aan elk project op de server. In plaats van dat elke Projecteigenaar een eigen identiteitsprovider instelt, stelt een master-admin er één in die de hele instantie bedient.

> [!NOTE]
> Globale SSO, inclusief de instantiebrede schakelaar "Require SSO to Sign In", maakt deel uit van elke editie van OneUptime: elke zelf gehoste instantie heeft het, de Community Edition inbegrepen, en er is geen licentie voor nodig. Het hoort bij het instantiebeheer en geldt dus niet voor OneUptime Cloud. Zie [Enterprise Edition](/docs/self-hosted/enterprise) voor wat elke editie bevat.

:::cards
- [Een provider instellen](#globale-sso-instellen): Maak hem aan, geef uw identiteitsprovider de URL's van OneUptime en test hem.
- [Zo melden gebruikers zich aan](#zo-melden-gebruikers-zich-aan): Alleen bestaande leden, of nieuwkomers die worden toegevoegd aan de projecten die u koppelt.
- [SSO afdwingen](#sso-afdwingen): SSO verplichten voor één project, of voor de hele instantie en haar aanmeldpagina.
- [Een provider uitzetten](#een-provider-uitzetten-of-verwijderen): Wat er eindigt en welke wijzigingen OneUptime weigert.
:::

## Globale SSO en project-SSO vergeleken

|                       | Project-SSO                                         | Globale SSO                                          |
| --------------------- | --------------------------------------------------- | ---------------------------------------------------- |
| Ingesteld door        | Projecteigenaar of Projectbeheerder (Projectinstellingen)    | Master-admin van de instantie (Admin Dashboard)      |
| Bereik                | Eén project                                         | De hele instantie, aan elk project te koppelen       |
| Resultaat van aanmelden | Toegang tot dat ene project                       | Toegang tot elk project dat de gebruiker kan bereiken |

Voor de eigen provider van één project, zie [SSO](/docs/identity/sso).

## Globale SSO instellen

:::steps
### De lijst met providers openen

Meld u aan als master-admin en kies **Admin-dashboard** in uw gebruikersmenu. Ga daarna naar **Instellingen** > **Single sign-on**. Daar staan de SAML-providers van de instantie, dan haar OpenID Connect-providers, en tot slot de kaart **SSO vereisen**.

### De provider aanmaken

:::tabs
@tab SAML
- Klik op **SAML-provider toevoegen**.
- Voer een **Naam**, de **Aanmeldings-URL** en de **Uitgever** van uw identiteitsprovider in en plak het certificaat in het veld **Openbaar certificaat**. De rest staat al ingevuld onder **Meer velden**: de **Handtekeningmethode** (`RSA-SHA256`), de **Digest-methode** (`SHA256`) en een beschrijving (`Sign in with` en de naam). De twee methoden zijn alleen een notitie voor u: elk antwoord zegt zelf hoe het is ondertekend, en OneUptime controleert het met het certificaat. Bij het opslaan opent de pagina van de provider.
@tab OpenID Connect
- Klik op **OIDC-provider toevoegen**.
- Voer een **Naam**, de **Uitgever-URL** en de **Client-ID** en het **Client-secret** van de app in die u in uw IdP hebt geregistreerd. De discovery-URL van de IdP in **Uitgever-URL** plakken werkt ook. De rest staat al ingevuld onder **Meer velden**: de **Discovery-URL** (de uitgever gevolgd door `/.well-known/openid-configuration`), de **Bereiken** (`openid email profile`), de claimnamen `email` en `name`, en een beschrijving (`Sign in with` en de naam). Wijzig ze alleen als uw IdP dat vraagt. Bij het opslaan opent de pagina van de provider.
:::

### De URL's van OneUptime in uw identiteitsprovider zetten

:::tabs
@tab SAML
Op de pagina van de provider toont de kaart **URL's van de identiteitsprovider** de **ACS URL (Assertion Consumer Service / Reply URL)** en de **Issuer (Entity ID)**. Plak beide in uw identiteitsprovider (Okta, Microsoft Entra ID, OneLogin, JumpCloud en andere).
@tab OpenID Connect
Op de pagina van de provider toont de kaart **URL van de identiteitsprovider** de **Redirect URI (Callback URL)**. Voeg die toe aan de toegestane redirect-URI's van uw identiteitsprovider.
:::

### De provider inschakelen

Een nieuwe provider staat eerst uit. Klik op de pagina van de provider op **Configuratie bewerken** en zet **Ingeschakeld** aan.

Een globale provider inschakelen voegt hem alleen toe aan de single sign-on-opties van de aanmeldpagina — het dwingt nooit SSO af en sluit niemand buiten, dus u kunt hem veilig inschakelen, testen en zo nodig weer uitschakelen. Zolang de hele instantie SSO verplicht, biedt de aanmeldpagina wel alleen de ingeschakelde providers aan: test een provider voordat u SSO verplicht.

### De provider testen

Gebruik de link in de kaart **Deze SSO-provider testen** (**Deze OIDC-provider testen** voor OpenID Connect) om een volledige aanmelding via uw identiteitsprovider te doen. **Inloggen testen** in de rij van de provider op **Single sign-on** start dezelfde aanmelding in een nieuw tabblad. U hoeft eerst geen projecten te koppelen: de test meldt u aan in de projecten waar u al lid van bent. De provider moet ingeschakeld zijn om de link te laten werken.
:::

## Zo melden gebruikers zich aan

Hoe een globale provider zich gedraagt, hangt ervan af of u er projecten aan koppelt:

```mermaid title="Wat een globale provider bij het aanmelden doet"
flowchart TB
    S["Iemand meldt<br/>zich aan"] --> A{"Projecten<br/>gekoppeld?"}
    A -->|"Nee"| K{"Heeft een account?"}
    K -->|"Nee"| R["Geweigerd:<br/>eerst uitnodigen"]
    K -->|"Ja"| E["Aangemeld in de<br/>eigen projecten"]
    A -->|"Ja"| D{"Nieuw, met<br/>registratie<br/>uitgeschakeld?"}
    D -->|"Ja"| R
    D -->|"Nee"| P["Toegevoegd<br/>aan gekoppelde<br/>projecten<br/>waar hij nog<br/>niet in zit"]
    P --> E
```

- **Geen projecten gekoppeld (alle projecten / eerst uitnodigen):** gebruikers kunnen zich met de provider aanmelden en **elk project waar ze al lid van zijn** bereiken. Nieuwe gebruikers worden **niet** automatisch aangemaakt — een gebruiker moet eerst voor een project worden uitgenodigd. Gebruik dit voor bedrijfsbrede SSO als lidmaatschappen elders worden beheerd.

- **Projecten gekoppeld (auto-provisioning):** Open de provider en gebruik de tabel **Gekoppelde projecten** om een of meer projecten te koppelen, elk met een set standaardteams. Gebruikers die inloggen worden **automatisch geprovisioneerd** in die projecten en toegevoegd aan de standaardteams: nieuwkomers bij hun eerste aanmelding, en wie al een account heeft, zoals een account dat u met de hand hebt aangemaakt, bij de volgende. Een gekoppeld project begint met zijn ledenteam; kies andere teams als nieuwkomers met andere toegang moeten beginnen. Een gekoppeld project zonder teams voegt niemand toe. Voeg één project + teams tegelijk toe om de lijst op te bouwen; om een koppeling te wijzigen, verwijdert u deze en voegt u haar opnieuw toe.

Wie al lid is van een gekoppeld project, houdt daar zijn teams.

Twee vragen op de provider veranderen dit, ingeklapt onder **Meer velden**. Elke vraag begint bij het eerste antwoord:

| Vraag | Antwoorden |
| --- | --- |
| **Mensen zonder account** | **Krijgen er een bij hun eerste aanmelding**: ze worden lid van de gekoppelde projecten; is er geen gekoppeld, dan moeten ze eerst worden uitgenodigd. **Moeten eerst worden uitgenodigd**: mensen moeten voor een project zijn uitgenodigd voordat ze zich met deze provider kunnen aanmelden, ook als er projecten zijn gekoppeld. |
| **Waar deze aanmelding als SSO telt** | **Elk project**: projecten die SSO vereisen, accepteren een aanmelding met deze provider. **Alleen gekoppelde projecten**: aanmelden met deze provider voldoet alleen in de eraan gekoppelde projecten aan de SSO-plicht, dus mensen die al zijn aangemeld kunnen de toegang tot andere projecten verliezen. |

Met **Elk project** voldoet aanmelden met de provider in elk project waar de persoon bij hoort aan de SSO-plicht, en bepalen gekoppelde projecten alleen waar nieuwkomers worden toegevoegd: geen van beide antwoorden voegt iemand aan een project toe. Zolang er geen project met teams is gekoppeld, staat op de pagina van de provider onder **Mensen zonder account** dat nog niemand nieuw zich kan aanmelden.

## E-mailadressen die uw identiteitsprovider niet heeft geverifieerd

Een globale OpenID Connect-provider vindt het account dat hij aanmeldt aan de hand van het e-mailadres dat hij stuurt, net als de provider van een project, en de accounts van master-admins worden op dezelfde manier gevonden. Daarom meldt hij niemand aan met een adres waarvan de provider zegt dat hij het niet heeft geverifieerd, met een claim `email_verified` van `false` of van iets dat true noch false is. Anders kan iemand het adres van een master-admin op zijn account bij de provider zetten en zich als die persoon aanmelden bij de hele instantie. Een provider die `email_verified` als `true` stuurt, of helemaal niet, zoals Microsoft Entra ID, meldt mensen aan zoals voorheen.

Via authentik 2025.10 en later meldt niemand zich aan tot u de scope-mapping voor `email` ervan wijzigt, en via Keycloak niemand van wie het het adres niet heeft geverifieerd. Wat u daar wijzigt, wat zich nog aanmeldt en wat de persoon ziet, staat op de pagina [SSO](/docs/identity/sso#e-mailadressen-die-uw-identiteitsprovider-niet-heeft-geverifieerd). Master-admins met een wachtwoord kunnen zich daar intussen mee aanmelden, op `/accounts/admin-login` zolang de hele instantie SSO verplicht.

## Ook afmelden bij de identiteitsprovider

Afmelden bij OneUptime laat iemand aangemeld bij de identiteitsprovider, dus op een gedeelde computer komt de volgende persoon die zich met die provider aanmeldt binnen als degene die wegging. Klik bij een SAML- of OpenID Connect-provider op **Configuratie bewerken** en zet **Ook afmelden bij de identiteitsprovider** aan onder **Meer velden**: een afmelding bij OneUptime beëindigt dan ook de sessie bij de provider, en de provider stuurt de browser terug naar OneUptime. Het staat standaard uit, omdat het op een persoonlijke laptop iemand ook zou afmelden bij elke andere app die de provider gebruikt.

:::tabs
@tab SAML
Vul de afmeldings-URL van uw identiteitsprovider in als **Afmeldings-URL**, onder **Meer velden**: zonder kan de schakelaar niet aan. Geef uw identiteitsprovider daarna de **Single Logout URL** die de kaart **URL's van de identiteitsprovider** toont, en het certificaat waarmee OneUptime zijn afmeldverzoeken ondertekent, via **Ondertekeningscertificaat downloaden** op dezelfde kaart. Meldt iemand zich af bij de identiteitsprovider, of bij een andere app die hem gebruikt, dan meldt een identiteitsprovider die zijn apps afmeldverzoeken stuurt diegene ook af bij OneUptime.
@tab OpenID Connect
Registreer de omleidings-URI na afmelden die de kaart **URL van de identiteitsprovider** toont bij uw provider, als toegestane post-logout redirect URI. Een provider waarvan het discovery-document geen `end_session_endpoint` noemt, zoals Google, kan het niet aanzetten.
:::

Waar Okta, Microsoft Entra ID, Auth0 en Keycloak deze instellingen bewaren, staat op de pagina [SSO](/docs/identity/sso).

## Opnieuw aanmelden om te bevestigen dat u het bent

Wie zich alleen via een globale provider aanmeldt, bevestigt met **Opnieuw aanmelden** dat hij het is voordat hij wijzigt hoe hij zich aanmeldt of zijn account verwijdert: OneUptime stuurt hem terug naar de provider met `ForceAuthn="true"` voor SAML, of `prompt=login` en `max_age=0` voor OpenID Connect (alleen `prompt=login` voor Microsoft Entra ID), en telt het alleen als de provider in `AuthnInstant` of `auth_time` zegt dat hij zich op dat moment of daarna heeft aangemeld. Een globale provider toevoegen, wijzigen of verwijderen vraagt u eerst [te bevestigen dat u het bent](/docs/introduction/your-account#bevestigen-dat-u-het-bent).

Wat u instelt in Okta, Microsoft Entra ID, Keycloak en Google Workspace, staat op de pagina [SSO](/docs/identity/sso#opnieuw-aanmelden-om-te-bevestigen-dat-u-het-bent).

## SSO afdwingen

Een globale provider instellen dwingt niemand om hem te gebruiken; aanmelden met een wachtwoord blijft werken. Op een server die geen e-mail kan versturen, verwijdert iemands eerste aanmelding met de provider echter het wachtwoord, de passkeys, de tweefactorauthenticatie en de gekoppelde MCP-clients van het account en meldt het overal elders af, omdat iemand anders ze kan hebben ingesteld. Hetzelfde geldt voor een account dat de eigen SSO van een project heeft gemaakt. Om SSO te verplichten, zet u de verplichting aan voor een project of voor de hele instantie:

- **Per project:** een project kan SSO verplichten, en optioneel een *specifieke* provider (van het project of globaal). Staat **Aanmelden beheren met SSO** ook aan, dan krijgen mensen van wie elk project het aanmelden zo beheert in OneUptime geen wachtwoord, passkey of tweefactorauthenticatie. Zie [SSO verplichten voor uw project](/docs/identity/sso#sso-verplichten-voor-uw-project).
- **Instantiebreed:** de kaart **SSO vereisen** onderaan **Admin** > **Instellingen** > **Single sign-on** heeft een schakelaar **SSO vereisen om aan te melden** die SSO afdwingt voor elke gebruiker op de instantie. Hij vraagt om bevestiging voordat hij aangaat en slaat op zodra u bevestigt. Master-admins blijven uitgezonderd, zodat ze niet buitengesloten kunnen worden. Wie op een server die geen e-mail kan versturen pas na de registratie master-admin is geworden, stelt na de eerste aanmelding met de provider het best een nieuw wachtwoord in, want die aanmelding verwijdert het oude.

Zolang de hele instantie SSO verplicht:

- De aanmeldpagina biedt alleen SSO aan: een knop voor elke ingeschakelde globale provider, en geen wachtwoord, passkey, gemailde link, aanmelding met Google of Microsoft, of registratie. Het zoeken op e-mailadres, dat de eigen provider van een project vindt, blijft alleen zolang een project er een heeft.
- OneUptime weigert een wachtwoord, een passkey, een gemailde link, een aanmelding met Google of Microsoft en een registratie met "This server requires single sign-on (SSO). Sign in with SSO instead." Alleen het wachtwoord of de passkey van een master-admin meldt die nog aan. Mensen krijgen hun account door zich met SSO aan te melden of via een uitnodiging.
- Wie geen master-admin is, kan geen wachtwoord, passkey, beveiligingssleutel, authenticator-app, back-upcodes of tweefactorauthenticatie instellen, en een wachtwoordherstel stuurt hem geen link. Zijn **Gebruikersprofiel** heeft geen sectie **Beveiliging**, en het **Overzicht** noemt de providers waarmee hij zich aanmeldt. Wat hij eerder heeft ingesteld, blijft bewaard maar ongebruikt, totdat de verplichting wordt uitgezet.
- De kaart **SSO vereisen** toont hoeveel van hen nog een wachtwoord of tweefactorauthenticatie hebben opgeslagen, waarmee ze weer zouden kunnen aanmelden als SSO niet langer verplicht was. **Aanmeldinstellingen wissen** verwijdert hun wachtwoorden, passkeys, beveiligingssleutels, authenticator-apps en back-upcodes, zet tweefactorauthenticatie uit en beëindigt de sessies waarin ze zonder SSO zijn aangemeld, na een bevestiging. Het kan niet ongedaan worden gemaakt, master-admins houden de hunne, de projecten van elke persoon leggen het vast in hun auditlogboeken, en iedereen krijgt een e-mail over wat er is verwijderd en hoe diegene zich nu aanmeldt. Wissen vraagt u eerst [te bevestigen dat u het bent](/docs/introduction/your-account#bevestigen-dat-u-het-bent).
- Op de pagina **Authenticatie** van een persoon onder **Gebruikers** doet **Aanmeldinstellingen wissen** hetzelfde voor die ene persoon, en melden **Wachtwoord instellen** en **Wachtwoordherstellink versturen** dat een wachtwoord diegene niet zal aanmelden. Uw eigen instellingen kunt u daar niet wissen, en bij het wissen van die van een andere master-admin moet u bevestigen dat diegene er een is.
- Wie al met een wachtwoord is aangemeld, meldt zich met SSO aan om een project te openen. Diegene komt op de single sign-on-pagina van het project, die de eigen providers van het project biedt en de globale providers die mensen in het project aanmelden. De kaart **SSO vereisen** toont hoeveel mensen nog zonder SSO zijn ingelogd, en **Ze uitloggen** beëindigt hun sessies op elk apparaat tegelijk. Hoofdbeheerders blijven ingelogd.
- Master-admins melden zich met hun wachtwoord aan op `/accounts/admin-login`, een adres waar de aanmeldpagina niet naar linkt. De kaart **SSO vereisen** toont het volledige adres onder de schakelaar, als **Inloggen voor hoofdbeheerders**: bewaar het, om de verplichting uit te zetten als uw identiteitsprovider niet meer werkt.

Om **SSO vereisen om aan te melden** aan te zetten, is een SSO-provider nodig die mensen aanmeldt, zodat niemand erdoor wordt buitengesloten:

- Voor de hele instantie heeft elk project dat zelf geen SSO verplicht er een nodig: een eigen SAML- of OIDC-provider die aanstaat, of een globale provider die aanstaat en mensen in het project aanmeldt. Zolang een project er geen heeft, wordt het aanzetten van de schakelaar geweigerd en noemt de melding de projecten (of, als het er veel zijn, de eerste en hoeveel het er zijn). Zet eerst een globale provider aan, of een provider in die projecten. Een project dat een specifieke provider verplicht, heeft precies die nodig: zolang hij uitstaat, is verwijderd of geen mensen in het project aanmeldt, noemt de melding dat project apart — zet eerst die provider aan of verplicht daar een andere.
- Voor een project wordt hetzelfde gevraagd van dat project, en van de provider die het verplicht als het er een verplicht.
- Een opslag die **SSO vereisen om aan te melden** als ingeschakeld verstuurt terwijl het al aanstaat — met andere instellingen of via de API — wordt op dezelfde manier gecontroleerd, voor de instantie of voor een project, net als een opslag die de provider noemt die een project al verplicht.
- Voor een nieuw project, dat nog geen eigen provider heeft: zolang de instantie SSO verplicht, vereist het aanmaken van een project een globale provider die aanstaat en mensen in elk project aanmeldt, anders zou niemand, ook niet degene die het aanmaakt, het kunnen openen. Zonder zo'n provider wordt het aanmaken van een project geweigerd, en vraagt de melding een serverbeheerder er een aan te zetten. Master-admins kunnen nog steeds projecten aanmaken. Een project dat wordt aangemaakt met **SSO vereisen om aan te melden** al aan, heeft hetzelfde nodig, wie het ook aanmaakt.

Uitzetten wordt nooit geweigerd.

## Een provider uitzetten of verwijderen

Een globale provider uitzetten, verwijderen of beperken tot zijn gekoppelde projecten beëindigt de aanmeldingen die hij heeft gegeven waar hij geen mensen meer aanmeldt. Waar SSO verplicht is, moeten mensen die zich ermee hebben aangemeld zich bij hun volgende verzoek opnieuw met SSO aanmelden, krijgen hun geopende pagina's meteen geen live-updates meer, en werkt een MCP-client die iemand na het aanmelden ermee heeft gekoppeld niet meer in het project.

De provider weer aanzetten brengt die aanmeldingen niet terug: mensen melden zich er opnieuw mee aan. Een provider die al uitstond toen u upgradede, geldt als uitgezet bij de upgrade.

Een nieuw certificaat of client-secret, andere URL's of een nieuwe naam laten iedereen aangemeld.

### Elk project dat SSO verplicht, houdt een weg naar binnen

Een project dat SSO verplicht, zelf of omdat de hele instantie dat doet, houdt altijd een provider waarmee mensen zich erin kunnen aanmelden. Daarom worden deze wijzigingen geweigerd zolang ze zo'n project helemaal zonder provider zouden laten, of het de verplichte provider zouden afnemen:

- een globale provider uitzetten, verwijderen of beperken tot zijn gekoppelde projecten;
- bij een provider die tot zijn gekoppelde projecten is beperkt: zijn eerste project koppelen (tot dan meldt hij mensen in elk project aan), een koppeling uitzetten, haar naar een ander project of een andere provider verplaatsen, of haar verwijderen.

De melding noemt de projecten, of de eerste en hoeveel het er zijn. Zet eerst een andere provider voor ze aan, een eigen of een globale, of zet daar **SSO vereisen om aan te melden** uit. Een project dat juist deze provider verplicht, wordt apart genoemd: verplicht daar eerst een andere provider of zet **SSO vereisen om aan te melden** uit.

Wijzigingen waarmee een provider meer mensen aanmeldt — hem of een koppeling aanzetten, de beperking opheffen — worden nooit geweigerd. Ze bereiken alle appservers meteen, net als het uitzetten van **SSO vereisen om aan te melden**: mensen kunnen zich direct met de provider aanmelden. Alleen als er op precies dat moment een andere wijziging aan dezelfde provider wordt opgeslagen, kan een appserver tot een minuut nodig hebben om bij te werken.

Twee wijzigingen in wie zich kan aanmelden, worden na elkaar gecontroleerd. Wordt er op hetzelfde moment een andere opgeslagen die langer duurt dan normaal — het aanzetten van **SSO vereisen om aan te melden** voor de hele instantie leest elk project —, dan wordt een wijziging geweigerd met "Another change to who can sign in with SSO is being saved. Try again in a moment.": sla haar opnieuw op. Een project dat op dat moment wordt aangemaakt, wacht ook op de wijziging, en als het te lang wacht, wordt het geweigerd met "The server's SSO settings are being changed. Create the project again in a moment."

## Problemen oplossen

:::details "You must be invited to a project on this OneUptime instance before you can sign in with SSO"
De persoon heeft nog geen OneUptime-account en de provider maakt er geen aan: er is geen project met teams aan gekoppeld, of **Mensen zonder account** staat op **Moeten eerst worden uitgenodigd**. Nodig de persoon uit voor een project of koppel een project aan de provider, met de teams waar de persoon bij komt. Het log van de server zegt welke van de twee redenen het is, zonder de persoon te noemen.
:::

:::details "This SSO provider does not grant access to any project you are a member of"
**Waar deze aanmelding als SSO telt** staat op **Alleen gekoppelde projecten** en de persoon is geen lid van een project dat aan de provider is gekoppeld. Koppel een van de projecten van de persoon, of voeg de persoon toe aan een gekoppeld project.
:::

:::details "You are not a member of any project on this OneUptime instance"
De persoon heeft een account, maar hoort bij geen enkel project, en de provider heeft niets om de persoon aan toe te voegen. Nodig de persoon uit voor een project of koppel een project met standaardteams aan de provider.
:::

:::details "Issuer URL does not match"
Bij een SAML-provider is de uitgever in het antwoord van uw identiteitsprovider niet de **Uitgever** die op de provider is opgeslagen. Kopieer hem opnieuw uit uw identiteitsprovider; beide moeten exact overeenkomen.
:::

:::details "SAML Audience does not match"
Bij een SAML-provider is het antwoord voor een andere applicatie gemaakt: de audience ervan is niet de **Issuer (Entity ID)** van de provider. Stel in uw identiteitsprovider de entity ID van de applicatie in op de **Issuer (Entity ID)** op de pagina van de provider. "SAML Recipient does not match" en "SAML Destination does not match" betekenen hetzelfde voor de reply URL ervan: stel die in op de **ACS URL (Assertion Consumer Service / Reply URL)**.
:::

:::details "SAML response was already used"
Met elk antwoord van uw identiteitsprovider wordt maar één keer aangemeld, en alleen in de minuten nadat het is uitgegeven: daarna wordt het geweigerd met "SAML response has expired". Meld u opnieuw aan. Verlopen antwoorden steeds weer, controleer dan de klokken van deze server en van uw identiteitsprovider.
:::

:::details "Your identity provider did not confirm your email address."
De OpenID Connect-provider stuurde `email_verified` als `false`, of als iets dat true noch false is, dus OneUptime heeft niemand aangemeld, ook geen master-admin. Laat het adres verifiëren bij uw identiteitsprovider, of markeer het daar als geverifieerd, en meld u opnieuw aan. Zie [E-mailadressen die uw identiteitsprovider niet heeft geverifieerd](#e-mailadressen-die-uw-identiteitsprovider-niet-heeft-geverifieerd).
:::

:::details "This server requires single sign-on (SSO). Sign in with SSO instead."
De hele instantie verplicht SSO, en dit was een aanmelding met een wachtwoord, een passkey, een gemailde link, Google of Microsoft, of een registratie. Meld u in plaats daarvan aan met een van de SSO-knoppen op de aanmeldpagina. Een master-admin meldt zich met zijn wachtwoord aan op `/accounts/admin-login`; om iedereen weer met een wachtwoord te laten aanmelden, zet hij **SSO vereisen om aan te melden** uit op **Single sign-on**.
:::

## Volgende stappen

:::cards
- [SSO](/docs/identity/sso): De eigen SAML- of OIDC-provider van een project instellen.
- [SCIM](/docs/identity/scim): Laat uw identiteitsprovider automatisch mensen toevoegen en verwijderen.
- [Gebruikers, teams en machtigingen](/docs/permissions/index): Wat de teams waarin nieuwkomers komen hun toestaan.
- [Hulp en ondersteuning](/docs/self-hosted/help-and-support): Mensen die een uitnodiging nodig hebben vertellen wie ze moeten vragen.
:::
