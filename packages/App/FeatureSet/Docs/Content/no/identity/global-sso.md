# Global SSO

Med global SSO setter en **instansadministrator** i OneUptime (master-admin) opp en SAML 2.0- eller OpenID Connect-identitetsleverandør (OIDC) **én gang**, på instansnivå, og kobler den til hvilket som helst prosjekt på serveren. I stedet for at hver Prosjekteier setter opp sin egen identitetsleverandør, setter en master-admin opp én som betjener hele instansen.

> [!NOTE]
> Global SSO, inkludert den instansomfattende bryteren "Require SSO to Sign In", er en del av alle OneUptime-utgaver: alle selvhostede instanser har det, også Community Edition, og det krever ingen lisens. Det hører til instansadministrasjonen og gjelder derfor ikke for OneUptime Cloud. Se [Enterprise Edition](/docs/self-hosted/enterprise) for hva hver utgave inneholder.

:::cards
- [Sett opp en leverandør](#sette-opp-global-sso): Opprett den, gi identitetsleverandøren din URL-ene til OneUptime, og test den.
- [Slik logger brukere inn](#slik-logger-brukere-inn): Bare eksisterende medlemmer, eller nye personer lagt til i prosjektene du knytter til.
- [Håndhev SSO](#håndhev-sso): Krev SSO for ett prosjekt, eller for hele instansen og påloggingssiden dens.
- [Slå av en leverandør](#slå-av-eller-slette-en-leverandør): Hva som opphører, og hvilke endringer OneUptime avviser.
:::

## Global SSO og prosjekt-SSO

|                     | Prosjekt-SSO                                       | Global SSO                                          |
| ------------------- | -------------------------------------------------- | --------------------------------------------------- |
| Settes opp av       | Prosjekteier eller Prosjektadministrator (Prosjektinnstillinger) | Instansens master-admin (Admin Dashboard)          |
| Omfang              | Ett enkelt prosjekt                                | Hele instansen, kan kobles til alle prosjekter      |
| Resultat av pålogging | Tilgang til det ene prosjektet                   | Tilgang til alle prosjekter brukeren kan nå         |

Se [SSO](/docs/identity/sso) for et enkelt prosjekts egen leverandør.

## Sette opp global SSO

:::steps
### Åpne listen over leverandører

Logg inn som master-admin, og velg **Admin-dashbord** i brukermenyen. Gå deretter til **Innstillinger** > **Enkel pålogging**. Siden viser instansens SAML-leverandører, deretter OpenID Connect-leverandørene og til slutt kortet **Krev SSO**.

### Opprett leverandøren

:::tabs
@tab SAML
- Klikk på **Legg til SAML-leverandør**.
- Skriv inn et **Navn**, **Påloggings-URL** og **Utsteder** fra identitetsleverandøren din, og lim inn **Offentlig sertifikat**. Resten er allerede fylt ut under **Flere felt**: **Signaturmetode** (`RSA-SHA256`), **Digest-metode** (`SHA256`) og en beskrivelse (`Sign in with` og navnet). De to metodene er bare et notat til deg: hvert svar sier selv hvordan det er signert, og OneUptime kontrollerer det med sertifikatet. Når du lagrer, åpnes siden til leverandøren.
@tab OpenID Connect
- Klikk på **Legg til OIDC-leverandør**.
- Skriv inn et **Navn**, **Utsteder-URL** og **Klient-ID** og **Klienthemmelighet** for appen du registrerte i IdP-en din. Det fungerer også å lime inn oppdagelses-URL-en til IdP-en i **Utsteder-URL**. Resten er allerede fylt ut under **Flere felt**: **Oppdagelses-URL** (utstederen etterfulgt av `/.well-known/openid-configuration`), **Omfang** (`openid email profile`), kravnavnene `email` og `name` og en beskrivelse (`Sign in with` og navnet). Endre dem bare hvis IdP-en din krever det. Når du lagrer, åpnes siden til leverandøren.
:::

### Kopier URL-ene til OneUptime inn i identitetsleverandøren din

:::tabs
@tab SAML
På siden til leverandøren viser kortet **URL-ene til identitetsleverandøren** **ACS URL (Assertion Consumer Service / Reply URL)** og **Issuer (Entity ID)**. Lim inn begge i identitetsleverandøren din (Okta, Microsoft Entra ID, OneLogin, JumpCloud og andre).
@tab OpenID Connect
På siden til leverandøren viser kortet **URL-en til identitetsleverandøren** **Redirect URI (Callback URL)**. Legg den til i identitetsleverandørens tillatte redirect-URI-er.
:::

### Slå på leverandøren

En ny leverandør starter avslått. Klikk på **Rediger konfigurasjon** på siden til leverandøren, og slå på **Aktivert**.

Å slå på en global leverandør legger den bare til blant påloggingssidens valg for enkel pålogging — den håndhever aldri SSO og stenger ingen ute, så det er trygt å slå den på, teste den og slå den av igjen om nødvendig. Så lenge hele instansen krever SSO, tilbyr påloggingssiden likevel bare leverandørene som er slått på: test en leverandør før du krever SSO.

### Test leverandøren

Bruk lenken i kortet **Test denne SSO-leverandøren** (**Test denne OIDC-leverandøren** for OpenID Connect) til å gjennomføre en fullstendig pålogging via identitetsleverandøren din. **Test innlogging** i leverandørens rad på **Enkel pålogging** starter den samme påloggingen i en ny fane. Du trenger ikke knytte til prosjekter først: testen logger deg inn i prosjektene du allerede er med i. Leverandøren må være slått på for at lenken skal virke.
:::

## Slik logger brukere inn

Hvordan en global leverandør oppfører seg, avhenger av om du knytter prosjekter til den:

```mermaid title="Hva en global leverandør gjør ved pålogging"
flowchart TB
    S["Noen logger inn"] --> A{"Prosjekter<br/>tilknyttet?"}
    A -->|"Nei"| K{"Har en konto?"}
    K -->|"Nei"| R["Avvist:<br/>inviter først"]
    K -->|"Ja"| E["Logget inn i<br/>egne prosjekter"]
    A -->|"Ja"| D{"Ny, med<br/>registrering<br/>slått av?"}
    D -->|"Ja"| R
    D -->|"Nei"| P["Lagt til i<br/>tilknyttede<br/>prosjekter<br/>personen ikke<br/>er med i ennå"]
    P --> E
```

- **Ingen prosjekter tilknyttet (alle prosjekter / invitasjon først):** Brukere kan logge inn med leverandøren og nå **alle prosjekter de allerede er medlem av**. Nye brukere opprettes **ikke** automatisk — en bruker må først inviteres til et prosjekt. Bruk dette for SSO i hele virksomheten når medlemskap styres et annet sted.

- **Prosjekter knyttet til (automatisk klargjøring):** Åpne leverandøren og bruk tabellen **Tilknyttede prosjekter** for å knytte til ett eller flere prosjekter, hvert med et sett standardteam. Brukere som logger inn blir **automatisk klargjort** inn i disse prosjektene og lagt til i standardteamene: en ny person ved sin første innlogging, og en som allerede har en konto, for eksempel en du har opprettet manuelt, ved neste. Et prosjekt du knytter til, starter med medlemsteamet sitt; velg andre team hvis nye brukere skal starte med annen tilgang. Et tilknyttet prosjekt uten team legger ikke til noen. Legg til ett prosjekt + team om gangen for å bygge listen; for å endre en tilknytning, slett den og legg den til på nytt.

En person som allerede er medlem av et tilknyttet prosjekt, beholder teamene sine der.

To spørsmål på leverandøren endrer dette, foldet sammen under **Flere felt**. Hvert begynner på sitt første svar:

| Spørsmål | Svar |
| --- | --- |
| **Personer uten konto** | **Får en ved første pålogging**: de blir med i de tilknyttede prosjektene; er ingen tilknyttet, må de inviteres først. **Må inviteres først**: personer må være invitert til et prosjekt før de kan logge inn med denne leverandøren, også når prosjekter er tilknyttet. |
| **Hvor denne påloggingen teller som SSO** | **Alle prosjekter**: prosjekter som krever SSO, godtar en pålogging med denne leverandøren. **Bare tilknyttede prosjekter**: pålogging med denne leverandøren oppfyller SSO-kravet bare i prosjektene som er knyttet til den, så personer som allerede er logget inn, kan miste tilgangen til andre prosjekter. |

Med **Alle prosjekter** oppfyller pålogging med leverandøren SSO-kravet i alle prosjekter personen hører til, og tilknyttede prosjekter avgjør bare hvor nye personer legges til: ingen av de to svarene legger noen til i et prosjekt. Så lenge ikke noe prosjekt med team er knyttet til, står det på siden til leverandøren under **Personer uten konto** at ingen nye kan logge på ennå.

## E-postadresser identitetsleverandøren din ikke har bekreftet

En global OpenID Connect-leverandør finner kontoen den logger på ut fra e-postadressen den sender, slik et prosjekts leverandør gjør, og kontoene til master-admins blir funnet på samme måte. Derfor logger den ikke på noen med en adresse leverandøren sier at den ikke har bekreftet, med en claim `email_verified` på `false` eller på noe som verken er true eller false. Ellers kunne noen sette adressen til en master-admin på kontoen sin hos leverandøren og logge på hele instansen som vedkommende. En leverandør som sender `email_verified` som `true`, eller ikke sender den, slik Microsoft Entra ID gjør, logger på folk som før.

Gjennom authentik 2025.10 og nyere logger ingen på før du endrer scope-mappingen for `email` der, og gjennom Keycloak ingen som har en adresse den ikke har bekreftet. Hva du skal endre der, hva som fortsatt logger på og hva personen ser, står på siden [SSO](/docs/identity/sso#e-postadresser-identitetsleverandøren-din-ikke-har-bekreftet). Master-admins med et passord kan logge på med det i mellomtiden, på `/accounts/admin-login` så lenge hele instansen krever SSO.

## Logg også ut av identitetsleverandøren

Når man logger ut av OneUptime, forblir man pålogget hos identitetsleverandøren, så på en delt datamaskin kommer den neste som logger inn med den leverandøren, inn som den som gikk. Klikk på **Rediger konfigurasjon** på en SAML- eller OpenID Connect-leverandør, og slå på **Logg også ut av identitetsleverandøren** under **Flere felt**: Utlogging av OneUptime avslutter da også økten hos leverandøren, og leverandøren sender nettleseren tilbake til OneUptime. Den er slått av som standard, siden den på en personlig bærbar også ville logge personen ut av alle andre apper som bruker leverandøren.

:::tabs
@tab SAML
Skriv inn utloggings-URL-en til identitetsleverandøren din som **Utloggings-URL** under **Flere felt**: Uten den kan bryteren ikke slås på. Gi deretter identitetsleverandøren **Single Logout URL** som kortet **URL-ene til identitetsleverandøren** viser, og sertifikatet som OneUptime signerer utloggingsforespørslene sine med, via **Last ned signeringssertifikat** på samme kort. Når personen logger ut hos identitetsleverandøren eller av en annen app som bruker den, logger en identitetsleverandør som sender utloggingsforespørsler til appene sine, også personen ut av OneUptime.
@tab OpenID Connect
Registrer omdirigerings-URI-en etter utlogging som kortet **URL-en til identitetsleverandøren** viser, hos leverandøren din som tillatt post-logout redirect URI. En leverandør med et oppdagelsesdokument som ikke nevner noe `end_session_endpoint`, som Google, kan ikke slå den på.
:::

Hvor Okta, Microsoft Entra ID, Auth0 og Keycloak har disse innstillingene, står på siden [SSO](/docs/identity/sso).

## Logge på igjen for å bekrefte at det er deg

Den som bare logger på via en global leverandør, bekrefter at det er dem med **Logg på igjen** før de endrer hvordan de logger på, eller sletter kontoen sin: OneUptime sender dem tilbake til leverandøren med `ForceAuthn="true"` for SAML, eller `prompt=login` og `max_age=0` for OpenID Connect (bare `prompt=login` til Microsoft Entra ID), og teller det bare når leverandøren sier i `AuthnInstant` eller `auth_time` at de logget på i det øyeblikket eller senere. Når du legger til, endrer eller sletter en global leverandør, blir du først bedt om å [bekrefte at det er deg](/docs/introduction/your-account#bekreft-at-det-er-deg).

Hva du skal stille inn i Okta, Microsoft Entra ID, Keycloak og Google Workspace, står på siden [SSO](/docs/identity/sso#logge-på-igjen-for-å-bekrefte-at-det-er-deg).

## Håndhev SSO

Å sette opp en global leverandør tvinger ingen til å bruke den; pålogging med passord fungerer fortsatt. På en server som ikke kan sende e-post, fjerner en persons første pålogging med leverandøren likevel kontoens passord, passnøkler, tofaktorautentisering og tilkoblede MCP-klienter og logger den ut alle andre steder, fordi noen andre kan ha satt dem opp. Det samme gjelder en konto som et prosjekts egen SSO har opprettet. For å kreve SSO slår du på kravet for et prosjekt eller for hele instansen:

- **Per prosjekt:** et prosjekt kan kreve SSO, og eventuelt kreve en *bestemt* leverandør (prosjekt eller global). Er **Styr pålogging med SSO** også slått på, får personer der alle prosjektene styrer påloggingen slik, ikke passord, passnøkkel eller tofaktorautentisering i OneUptime. Se [Krev SSO for prosjektet ditt](/docs/identity/sso#krev-sso-for-prosjektet-ditt).
- **Hele instansen:** kortet **Krev SSO** nederst på **Admin** > **Innstillinger** > **Enkel pålogging** har en bryter **Krev SSO for å logge på** som håndhever SSO for alle brukere på instansen. Den ber om bekreftelse før den slås på, og lagres så snart du bekrefter. Master-admins forblir unntatt, slik at de ikke kan bli utestengt. På en server som ikke kan sende e-post, bør den som er blitt master-admin etter registreringen, angi et nytt passord etter sin første pålogging med leverandøren, som fjerner det gamle.

Så lenge hele instansen krever SSO:

- Påloggingssiden tilbyr bare SSO: en knapp for hver global leverandør som er slått på, og ikke passord, passnøkkel, lenke på e-post, Google- eller Microsoft-pålogging eller registrering. Den beholder oppslaget via e-post, som finner et prosjekts egen leverandør, bare så lenge et prosjekt har en.
- OneUptime avviser et passord, en passnøkkel, en lenke på e-post, en Google- eller Microsoft-pålogging og en registrering med "This server requires single sign-on (SSO). Sign in with SSO instead." Bare en master-admins passord eller passnøkkel logger fortsatt vedkommende inn. Folk får kontoen sin ved å logge inn med SSO eller gjennom en invitasjon.
- Personer som ikke er master-admins, kan ikke sette opp passord, passnøkkel, sikkerhetsnøkkel, autentiseringsapp, reservekoder eller tofaktorautentisering, og en tilbakestilling av passordet sender dem ingen lenke. **Brukerprofil** deres har ingen del som heter **Sikkerhet**, og **Oversikt** der viser leverandørene de logger på med. Det de har satt opp før, blir lagret, men ubrukt, til kravet slås av.
- Kortet **Krev SSO** viser hvor mange av dem som fortsatt har et passord eller tofaktorautentisering lagret, som ville logget dem på igjen hvis SSO ikke lenger var påkrevd. **Fjern påloggingsinnstillinger** sletter passordene, passnøklene, sikkerhetsnøklene, autentiseringsappene og reservekodene deres, slår av tofaktorautentisering og avslutter øktene de logget på uten SSO, etter å ha spurt. Det kan ikke angres, master-admins beholder sine, prosjektene til hver person registrerer det i revisjonsloggene sine, og hver person får en e-post om hva som ble fjernet og hvordan vedkommende logger på nå. Når du fjerner, blir du først bedt om å [bekrefte at det er deg](/docs/introduction/your-account#bekreft-at-det-er-deg).
- På siden **Autentisering** for en person under **Brukere** gjør **Fjern påloggingsinnstillinger** det samme for den ene personen, og **Angi passord** og **Send tilbakestillingslenke** sier at et passord ikke vil logge vedkommende på. Du kan ikke fjerne dine egne der, og når du fjerner innstillingene til en annen master-admin, må du bekrefte at vedkommende er master-admin.
- Den som allerede er logget inn med passord, logger inn med SSO for å åpne et prosjekt. Vedkommende havner på prosjektets side for enkel pålogging, som tilbyr prosjektets egne leverandører og de globale leverandørene som logger folk inn i det. Kortet **Krev SSO** viser hvor mange som fortsatt er logget inn uten SSO, og **Logg dem ut** avslutter øktene deres på alle enheter på én gang. Hovedadministratorer forblir pålogget.
- Master-admins logger inn med passordet sitt på `/accounts/admin-login`, en adresse påloggingssiden ikke lenker til. Kortet **Krev SSO** viser hele adressen under bryteren som **Innlogging for hovedadministratorer**: ta vare på den, så du kan slå av kravet hvis identitetsleverandøren din slutter å virke.

Å slå på **Krev SSO for å logge på** krever en SSO-leverandør som logger personer inn, slik at ingen blir utestengt av det:

- For hele instansen trenger hvert prosjekt som ikke selv krever SSO, én: en av prosjektets egne SAML- eller OIDC-leverandører som er slått på, eller en global leverandør som er slått på og logger personer inn i det. Så lenge et prosjekt ikke har noen, avvises det å slå på bryteren, og meldingen nevner prosjektene (eller, når det er mange, de første og hvor mange). Slå først på en global leverandør, eller en leverandør i disse prosjektene. Et prosjekt som krever en bestemt leverandør, trenger akkurat den: så lenge den er slått av, slettet eller ikke logger personer inn i prosjektet, nevner meldingen prosjektet for seg — slå først på den leverandøren, eller krev en annen der.
- For et prosjekt stilles det samme kravet til prosjektet, og til leverandøren det krever, hvis det krever en.
- En lagring som sender **Krev SSO for å logge på** som slått på mens det allerede er slått på — sammen med andre innstillinger eller fra API-et — kontrolleres på samme måte, for instansen eller for et prosjekt, og det samme gjelder en lagring som nevner leverandøren et prosjekt allerede krever.
- For et nytt prosjekt, som ennå ikke har sin egen leverandør: så lenge instansen krever SSO, krever det å opprette et prosjekt en global leverandør som er slått på og logger personer inn i alle prosjekter, ellers kunne ingen, heller ikke den som oppretter det, åpne det. Uten en slik avvises opprettelsen av et prosjekt, og meldingen ber en serveradministrator slå på en. Master-admins kan fortsatt opprette prosjekter. Et prosjekt som opprettes med **Krev SSO for å logge på** allerede slått på, trenger det samme, uansett hvem som oppretter det.

Å slå det av avvises aldri.

## Slå av eller slette en leverandør

Å slå av en global leverandør, slette den eller begrense den til prosjektene som er knyttet til den, avslutter påloggingene den har gitt der den ikke lenger logger personer inn. Der SSO kreves, må personer som logget inn med den, logge inn med SSO på nytt ved neste forespørsel, sidene de har åpne, slutter umiddelbart å få liveoppdateringer, og en MCP-klient som noen koblet til etter å ha logget inn med den, slutter å virke i prosjektet.

Å slå på leverandøren igjen henter ikke tilbake disse påloggingene: personene logger inn med den på nytt. En leverandør som allerede var slått av da du oppgraderte, regnes som slått av ved oppgraderingen.

Et nytt sertifikat eller klienthemmelighet, andre URL-er eller et nytt navn holder alle innlogget.

### Alle prosjekter som krever SSO, beholder en vei inn

Et prosjekt som krever SSO, selv eller fordi hele instansen gjør det, beholder alltid en leverandør personer kan logge inn i det med. Derfor avvises disse endringene så lenge de ville etterlate et slikt prosjekt helt uten leverandør, eller ta fra det leverandøren det krever:

- å slå av en global leverandør, slette den eller begrense den til prosjektene som er knyttet til den;
- for en leverandør som er begrenset til prosjektene som er knyttet til den: å knytte til det første prosjektet (inntil da logger den personer inn i alle prosjekter), slå av en tilknytning, flytte den til et annet prosjekt eller en annen leverandør, eller fjerne den.

Meldingen nevner prosjektene, eller de første og hvor mange det er. Slå først på en annen leverandør for dem, en av deres egne eller en global, eller slå av **Krev SSO for å logge på** der. Et prosjekt som krever akkurat denne leverandøren, nevnes for seg: krev først en annen leverandør der, eller slå av **Krev SSO for å logge på**.

Endringer som lar en leverandør logge inn flere personer — å slå den eller en tilknytning på, å oppheve begrensningen — avvises aldri. De når alle appservere med en gang, akkurat som det å slå av **Krev SSO for å logge på**: personer kan logge inn med leverandøren umiddelbart. Bare når en annen endring av samme leverandør lagres i akkurat det øyeblikket, kan en appserver bruke opptil ett minutt på å følge etter.

To endringer i hvem som kan logge inn, kontrolleres etter hverandre. Lagres en annen i samme øyeblikk og tar lengre tid enn vanlig — å slå på **Krev SSO for å logge på** for hele instansen leser alle prosjekter —, avvises en endring med "Another change to who can sign in with SSO is being saved. Try again in a moment.": lagre den på nytt. Et prosjekt som opprettes i det øyeblikket, venter også på endringen, og venter det for lenge, avvises det med "The server's SSO settings are being changed. Create the project again in a moment."

## Feilsøking

:::details "You must be invited to a project on this OneUptime instance before you can sign in with SSO"
Personen har ennå ingen OneUptime-konto, og leverandøren oppretter ingen: enten er ikke noe prosjekt med team knyttet til den, eller **Personer uten konto** står på **Må inviteres først**. Inviter personen til et prosjekt, eller knytt et prosjekt til leverandøren, med teamene personen blir med i. Serverens logg viser hvilken av de to grunnene det er, uten å nevne personen.
:::

:::details "This SSO provider does not grant access to any project you are a member of"
**Hvor denne påloggingen teller som SSO** står på **Bare tilknyttede prosjekter**, og personen er ikke medlem av noe prosjekt som er knyttet til leverandøren. Knytt til et av personens prosjekter, eller legg personen til i et tilknyttet prosjekt.
:::

:::details "You are not a member of any project on this OneUptime instance"
Personen har en konto, men hører ikke til noe prosjekt, og leverandøren har ingenting å legge vedkommende til i. Inviter personen til et prosjekt, eller knytt et prosjekt med standardteam til leverandøren.
:::

:::details "Issuer URL does not match"
For en SAML-leverandør er utstederen i svaret fra identitetsleverandøren din ikke den **Utsteder** som er lagret på leverandøren. Kopier den på nytt fra identitetsleverandøren din; de to må samsvare nøyaktig.
:::

:::details "SAML Audience does not match"
For en SAML-leverandør er svarets audience ikke leverandørens **Issuer (Entity ID)**: identitetsleverandøren din laget svaret for en annen applikasjon. Sett applikasjonens entity ID i identitetsleverandøren din til **Issuer (Entity ID)** på leverandørens side. "SAML Recipient does not match" og "SAML Destination does not match" betyr det samme for applikasjonens reply URL: sett den til **ACS URL (Assertion Consumer Service / Reply URL)**.
:::

:::details "SAML response was already used"
Hvert svar fra identitetsleverandøren din logger inn bare én gang, og bare innen noen minutter etter at det ble utstedt: deretter avvises det med "SAML response has expired". Logg inn på nytt. Hvis svarene fortsetter å utløpe, kontroller klokkene på denne serveren og hos identitetsleverandøren din.
:::

:::details "Your identity provider did not confirm your email address."
OpenID Connect-leverandøren sendte `email_verified` som `false`, eller som noe som verken er true eller false, så OneUptime logget ikke på noen, heller ikke en master-admin. Få adressen bekreftet hos identitetsleverandøren din, eller merk den som bekreftet der, og logg på igjen. Se [E-postadresser identitetsleverandøren din ikke har bekreftet](#e-postadresser-identitetsleverandøren-din-ikke-har-bekreftet).
:::

:::details "This server requires single sign-on (SSO). Sign in with SSO instead."
Hele instansen krever SSO, og dette var en pålogging med passord, passnøkkel, en lenke på e-post, Google eller Microsoft, eller en registrering. Logg heller inn med en av SSO-knappene på påloggingssiden. En master-admin logger inn med passordet sitt på `/accounts/admin-login`; for å la alle logge inn med passord igjen slår vedkommende av **Krev SSO for å logge på** på **Enkel pålogging**.
:::

## Neste steg

:::cards
- [SSO](/docs/identity/sso): Sett opp et prosjekts egen SAML- eller OIDC-leverandør.
- [SCIM](/docs/identity/scim): La identitetsleverandøren din legge til og fjerne personer automatisk.
- [Brukere, team og tillatelser](/docs/permissions/index): Hva teamene nye personer blir med i, gir dem lov til.
- [Hjelp og støtte](/docs/self-hosted/help-and-support): Fortell personer som trenger en invitasjon, hvem de skal spørre.
:::
