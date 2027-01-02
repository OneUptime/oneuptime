# SSO

Med single sign-on (SSO) logger personene i prosjektet ditt inn i OneUptime gjennom organisasjonens identitetsleverandør (IdP), via SAML 2.0 eller OpenID Connect. Du styrer tilgang, passord og flerfaktorautentisering på ett sted, og du kan kreve SSO for alle i prosjektet.

> [!NOTE]
> **Utgave:** SSO, inkludert "Require SSO to sign in", er en del av alle OneUptime-utgaver: selvhostede installasjoner får det i Community Edition, uten at det trengs lisens. På OneUptime Cloud er det tilgjengelig fra planen **Scale** og oppover. Se [Enterprise Edition](/docs/self-hosted/enterprise) for hva hver utgave inneholder.

:::cards
- [Sett opp en SAML-leverandør](#sette-opp-sso): Opprett den i OneUptime, og gi IdP-en din to URL-er.
- [Veiledninger for identitetsleverandører](#veiledninger-for-identitetsleverandører): Keycloak, Microsoft Entra ID og Okta, steg for steg.
- [OpenID Connect](#openid-connect-oidc): Logg inn via en OIDC-app i stedet.
- [Krev SSO](#krev-sso-for-prosjektet-ditt): Gjør SSO til den eneste veien inn i prosjektet.
:::

## Slik fungerer SAML-pålogging

En SAML-leverandør kobler ett prosjekt til én applikasjon i identitetsleverandøren din. Den som logger inn, velger prosjektet på OneUptime-siden **Logg inn med SSO**, logger inn hos IdP-en din og kommer tilbake innlogget.

```mermaid title="SAML-pålogging steg for steg"
sequenceDiagram
    actor U as Person
    participant O as OneUptime
    participant I as Identitetsleverandør
    U->>O: Logg inn med SSO,<br/>velg prosjektet
    O->>I: SAML-forespørsel til<br/>påloggings-URL-en
    I->>U: Påloggingsside
    U->>I: Påloggingsinformasjon og MFA
    I->>O: Signert assertion<br/>til Reply URL
    Note over O: Kontrollerer signaturen<br/>og utstederen,<br/>leser e-posten fra Name ID
    O->>U: Logget inn i prosjektet
```

OneUptime leser bare noen få ting fra assertionen som IdP-en din sender:

| Fra assertionen | Hva OneUptime gjør med det |
| --- | --- |
| Signatur | Kontrollerer den mot leverandørens **Offentlig sertifikat**. Svaret må være signert og må ikke være kryptert. |
| Issuer | Må samsvare nøyaktig med leverandørens **Utsteder**. |
| Audience | Må være leverandørens **Identifikator (Entity ID)**. Et svar som IdP-en din laget for en annen applikasjon, avvises. |
| Recipient og Destination | Må være leverandørens **Svar-URL**, adressen svaret ble sendt til. |
| `NotBefore` og `NotOnOrAfter` | Svaret godtas bare så lenge de tillater det, og senest 10 minutter etter at det ble utstedt, med 3 minutters slingringsmonn for klokker som går ulikt. |
| Name ID | Personens e-postadresse. Den må være en gyldig e-postadresse. |
| Navneattributter | Personens navn, som brukes når OneUptime oppretter kontoen: et visningsnavn (`displayName`, eller `http://schemas.microsoft.com/identity/claims/displayname`), eller et fornavn og etternavn (`firstName` og `lastName`, eller kravene `givenname` og `surname` som Microsoft Entra ID sender som standard). Valgfritt. |
| `http://schemas.microsoft.com/identity/claims/objectidentifier` | Personens objekt-ID, som Microsoft Entra ID sender som standard. Den første påloggingen gjennom leverandøren knytter kontoen til den, og en senere pålogging som oppgir kontoens e-postadresse med en annen objekt-ID, avvises. Valgfritt. |

Hvert svar logger inn bare én gang. Sendes det på nytt, for eksempel når du går tilbake i nettleseren etter innloggingen, avvises det: logg inn på nytt.

Personer som logger inn for første gang, blir med i leverandørens **Team**, og de avgjør hva personen kan gjøre: se [Roller og team for SSO-brukere](#roller-og-team-for-sso-brukere).

> [!NOTE]
> På OneUptime Cloud logger ikke OneUptime inn en person som logger inn i prosjektet for første gang med en av prosjektets SAML- eller OIDC-leverandører; i stedet sender OneUptime en lenke på e-post. Personen åpner lenken, bekrefter at denne leverandøren får logge vedkommende inn, med det andre steget sitt hvis vedkommende bruker tofaktorautentisering, og fortsetter påloggingen. Lenken virker én gang, i 24 timer. Dette skjer én gang for hver leverandør, og på nytt når leverandørens utsteder, URL-er, sertifikat, klient-ID eller e-postkrav endres, når personen tilbakestiller passordet sitt via e-post eller slår på tofaktorautentisering, og hvis personen forlater prosjektet og kommer tilbake. En person du inviterer, og hvis pålogging styres av SSO, får ikke en slik e-post, enten vedkommende allerede har en OneUptime-konto eller ikke, med mindre vedkommende bruker tofaktorautentisering: velger personen en av prosjektets leverandører på siden invitasjonen åpner, logges vedkommende inn med en gang, fordi lenken i invitasjonen allerede har bevist at innboksen er personens. Selvhostede installasjoner logger personer inn med en gang. På OneUptime Cloud får enhver pålogging som ikke går rett gjennom, det samme svaret, enten adressen har en konto eller ikke: den som ikke har en konto ennå, får også e-posten, og kontoen opprettes når personen bekrefter, mens en blokkert konto eller en OneUptime-administrator ikke får noen e-post. En selvhostet installasjon avviser i stedet disse to med én melding. Det eneste unntaket på OneUptime Cloud er en person med tofaktorautentisering som bekreftet en leverandør før OneUptime ba om det andre steget: vedkommende blir straks bedt om en kode, én gang, og får ingen e-post.

På en selvhostet installasjon som ikke kan sende e-post, har ingen bekreftet adressen til en konto som er opprettet med et passord, så noen andre kan ha satt den opp. En pålogging med prosjektets SSO avgjør ikke hvem kontoen tilhører, og fjerner derfor ingenting. Det avgjøres først ved den første påloggingen med serverens egen [globale SSO](/docs/identity/global-sso), Google eller Microsoft: OneUptime fjerner da passordet, passnøklene, tofaktorautentiseringen og de tilkoblede MCP-klientene til kontoen og logger den ut alle andre steder. Det skjer ikke mens hele serveren krever SSO. En konto som prosjektets SSO har opprettet, behandles på samme måte på alle selvhostede installasjoner, og der avgjøres det også av en innloggingslenke eller en tilbakestillingslenke fra en e-post.

På OneUptime Cloud tar en person som blir med i prosjektet via SSO en plass, akkurat som en person du inviterer. Hvis planen din har et fast antall plasser og alle er tatt, kan nye personer ikke bli med via SSO før en plass blir ledig.

## Sette opp SSO

Du trenger tillatelse til å legge til SSO-leverandører — **Prosjekteier**, **Prosjektadministrator** eller **Create Project SSO** — og på OneUptime Cloud planen **Scale**. Se [veiledningene for identitetsleverandører](#veiledninger-for-identitetsleverandører) for siden hos identitetsleverandøren din.

:::steps
1. **Gå til prosjektinnstillingene**

   - Åpne OneUptime-prosjektet ditt
   - Gå til **Prosjektinnstillinger** > **Sikkerhet** > **SSO**

2. **Opprett SSO-konfigurasjonen**

   - Klikk på **Legg til SAML-leverandør**
   - Skriv inn et **Navn** for SSO-konfigurasjonen (f.eks. "Keycloak SAML" eller "Okta SAML")
   - Skriv inn **Påloggings-URL** fra identitetsleverandøren din
   - Skriv inn **Utsteder** (Entity ID) fra identitetsleverandøren din
   - Lim inn **Offentlig sertifikat** fra identitetsleverandøren din
   - I steget **Pålogging** starter **Team** med medlemsteamet i prosjektet: personer som logger inn for første gang, blir med i disse teamene. Bare team du selv kunne invitert noen til, godtas: et team som gir mer tilgang enn du har, nevnes under **Team**
   - Resten er allerede fylt ut under **Flere felt**: **Signaturmetode** (`RSA-SHA256`), **Digest-metode** (`SHA256`) og en beskrivelse ("Sign in with" og navnet). De to metodene er bare et notat til deg: hvert svar sier selv hvordan det er signert, og OneUptime kontrollerer det med sertifikatet

3. **Hent SSO-metadataene fra OneUptime**
   - Når du lagrer, åpnes dialogen **SSO-konfigurasjon**. Du kan åpne den igjen med knappen **Vis SSO-konfigurasjon**
   - Kopier **Identifikator (Entity ID)**, for eksempel `https://oneuptime.com/<project-id>/<provider-id>` — den trengs i IdP-konfigurasjonen din
   - Kopier **Svar-URL (Assertion Consumer Service-URL)**, for eksempel `https://oneuptime.com/identity/idp-login/<project-id>/<provider-id>` — den trengs i IdP-konfigurasjonen din
   - En ny leverandør starter avslått. Når IdP-en din har disse to verdiene, redigerer du leverandøren og slår på **Aktivert**

4. **Test leverandøren**
   - Åpne lenken i kortet **SSO-påloggingslenke**, og velg leverandøren på siden som åpnes. Du sendes til påloggingssiden til identitetsleverandøren din og tilbake til OneUptime, innlogget
   - Når det fungerer, kan du [kreve SSO](#krev-sso-for-prosjektet-ditt) for prosjektet
:::

## Veiledninger for identitetsleverandører

Velg identitetsleverandøren din. Hver veiledning henter verdiene fra IdP-en, oppretter leverandøren i OneUptime og gir deretter IdP-en OneUptimes **Identifikator (Entity ID)** og **Svar-URL**.

:::tabs
@tab Keycloak
Keycloak er en populær åpen kildekode-løsning for identitets- og tilgangsstyring. Du trenger en kjørende Keycloak-instans med et realm, og administratortilgang til både Keycloak og OneUptime.

:::steps
1. **Samle verdiene fra realmet ditt**

   - **Påloggings-URL**: `https://<your-keycloak-domain>/auth/realms/<your-realm>/protocol/saml`
   - **Utsteder**: `https://<your-keycloak-domain>/auth/realms/<your-realm>`
   - **Sertifikat**: signeringssertifikatet til realmet. Åpne `https://<your-keycloak-domain>/auth/realms/<your-realm>/protocol/saml/descriptor` og kopier verdien `X509Certificate`, eller åpne **Realm settings** > **Keys** og klikk på **Certificate** ved RS256-nøkkelen

   Keycloak 17 og nyere leverer disse URL-ene uten prefikset `/auth`. Sett sertifikatet mellom sine egne linjer, slik:

   ```text
   -----BEGIN CERTIFICATE-----
   MIICnzCCAYcCBgFyPZ8QFzANBgkqhkiG.......
   -----END CERTIFICATE-----
   ```

2. **Opprett leverandøren i OneUptime**

   Gå til **Prosjektinnstillinger** > **Sikkerhet** > **SSO**, klikk på **Legg til SAML-leverandør**, og fyll ut:
   - **Navn**: et beskrivende navn (f.eks. `my-project-oneuptime`)
   - **Påloggings-URL** og **Utsteder**: verdiene ovenfor
   - **Offentlig sertifikat**: sertifikatet, mellom sine egne linjer `BEGIN CERTIFICATE` og `END CERTIFICATE`
   - **Signaturmetode** og **Digest-metode**: allerede angitt under **Flere felt** (`RSA-SHA256` og `SHA256`)

   Lagre, og kopier **Identifikator (Entity ID)** og **Svar-URL (Assertion Consumer Service-URL)** fra dialogen som åpnes.

3. **Opprett Keycloak-klienten**

   Åpne **Clients** i realmet ditt i Keycloak, og opprett en klient eller rediger en eksisterende:
   - **Client Protocol** (klienttype): `saml`
   - **Client ID**: **Identifikator (Entity ID)** fra OneUptime
   - **Root URL** og **Valid Redirect URIs**: OneUptime-URL-en din
   - **Assertion Consumer Service POST Binding URL**: **Svar-URL (Assertion Consumer Service-URL)** fra OneUptime

4. **Juster klientinnstillingene**

   - Sett **Name ID Format** til `email`, og slå på **Force Name ID Format**, slik at Keycloak alltid sender e-posten som Name ID
   - Slå av **Client signature required** (under **Signing keys config**) på klientens fane **Keys**: OneUptime signerer ikke påloggingsforespørslene sine

5. **Slå på leverandøren, og test den**

   Rediger leverandøren i OneUptime og slå på **Aktivert**, åpne deretter lenken i kortet **SSO-påloggingslenke**, og velg leverandøren. Du skal bli sendt til påloggingssiden til Keycloak og tilbake til OneUptime.
:::
@tab Microsoft Entra ID
Microsoft Entra ID (tidligere Azure AD / Active Directory) er Microsofts skybaserte identitetstjeneste. Du trenger en leietaker som støtter bedriftsapplikasjoner med SAML-SSO, og administratortilgang til både Entra ID og OneUptime. Finnes OneUptime i Microsoft Entra-applikasjonsgalleriet, legger du til appen derfra på OneUptime Cloud: den leveres med kravene OneUptime leser, og mønstrene for URL-ene til OneUptime.

:::steps
1. **Opprett en bedriftsapplikasjon i Entra ID**

   - Logg inn i [Microsoft Entra admin center](https://entra.microsoft.com)
   - Gå til **Identity** > **Applications** > **Enterprise applications**, og klikk på **+ New application**
   - Fra galleriet: søk etter OneUptime, velg den, og klikk på **Create**
   - Ellers: klikk på **+ Create your own application**, skriv inn et navn (f.eks. "OneUptime"), velg **Integrate any other application you don't find in the gallery (Non-gallery)**, og klikk på **Create**

2. **Kopier SAML-verdiene fra Entra ID**

   - Gå til **Single sign-on** i applikasjonen, og velg **SAML**
   - Last ned **Certificate (Base64)** under **SAML Certificates**, åpne filen i et tekstredigeringsprogram, og kopier innholdet
   - Kopier **Login URL** og **Microsoft Entra Identifier** (**Azure AD Identifier** i eldre leietakere) under **Set up OneUptime**

3. **Opprett leverandøren i OneUptime**

   Gå til **Prosjektinnstillinger** > **Sikkerhet** > **SSO**, klikk på **Legg til SAML-leverandør**, og fyll ut:
   - **Navn**: et beskrivende navn (f.eks. `Azure AD SAML`)
   - **Påloggings-URL**: **Login URL**
   - **Utsteder**: **Microsoft Entra Identifier**
   - **Offentlig sertifikat**: Base64-sertifikatet, inkludert linjene `BEGIN CERTIFICATE` og `END CERTIFICATE`
   - **Signaturmetode** og **Digest-metode**: allerede angitt under **Flere felt** (`RSA-SHA256` og `SHA256`)

   Lagre, og kopier **Identifikator (Entity ID)** og **Svar-URL (Assertion Consumer Service-URL)** fra dialogen som åpnes.

4. **Gi Entra ID URL-ene til OneUptime**

   Klikk på **Edit** under **Basic SAML Configuration**, og angi:
   - **Identifier (Entity ID)**: **Identifikator (Entity ID)** fra OneUptime
   - **Reply URL (Assertion Consumer Service URL)**: **Svar-URL** fra OneUptime

   Klikk på **Save**.

5. **Send e-posten som Name ID**

   Klikk på **Edit** under **Attributes & Claims**. Applikasjonen fra galleriet har allerede disse innstillingene: kontroller dem.
   - Sett **Unique User Identifier (Name ID)** til brukerens e-postadresse: `user.mail`, eller `user.userprincipalname` der det er e-postadressen
   - Sett **Name identifier format** til `Email address`
   - Behold standardkravene til Entra ID: nye kontoer får personens navn fra `givenname` og `surname`, og kontoen knyttes til personens objekt-ID, `objectidentifier`. Legg eventuelt til et krav med navnet `http://schemas.microsoft.com/identity/claims/displayname` og kildeattributtet `user.displayname`, slik at nye kontoer får visningsnavnet i stedet. OneUptime ignorerer de andre kravene

6. **Tildel brukere og grupper**

   Klikk på **+ Add user/group** under applikasjonens **Users and groups**, velg brukerne og gruppene som skal få SSO-tilgang, og klikk på **Assign**.

7. **Slå på leverandøren, og test den**

   Rediger leverandøren i OneUptime og slå på **Aktivert**, åpne deretter lenken i kortet **SSO-påloggingslenke**, og velg leverandøren. Du skal bli sendt til påloggingssiden til Microsoft og tilbake til OneUptime.
:::
@tab Okta
Okta er en mye brukt identitetsplattform med SAML-SSO. Du trenger en Okta-organisasjon med administratortilgang, og administratortilgang til OneUptime. Finnes OneUptime i Okta Integration Network, legger du til appen derfra på OneUptime Cloud: den logger personer inn fra OneUptime-siden **Logg inn med SSO** og fra Okta-dashbordet deres, gir dem en konto ved første pålogging og ber om to ID-er i stedet for URL-ene til OneUptime.

:::steps
1. **Legg til OneUptime i Okta**

   - Gå til **Applications** > **Applications** i Okta Admin Console
   - Fra Okta Integration Network: klikk på **Browse App Catalog**, søk etter OneUptime, og klikk på **Add Integration**. Okta ber om **OneUptime Project ID** og **OneUptime SSO Provider ID** før OneUptime kan vise dem: skriv inn `0` i begge inntil videre; du erstatter dem i steg 4. Klikk på **Done**, og fortsett med steg 2
   - Ellers: klikk på **Create App Integration**, velg **SAML 2.0**, og klikk på **Next**, skriv inn "OneUptime" som **App name**, og klikk på **Next**
   - Okta ber om URL-ene til OneUptime før den viser sine egne. Skriv inn OneUptime-adressen din (for eksempel `https://oneuptime.com`) som **Single sign-on URL** og som **Audience URI (SP Entity ID)** inntil videre: begge erstatter du i steg 4
   - Sett **Name ID format** til `EmailAddress` og **Application username** til `Email`
   - Klikk på **Next**, velg **I'm an Okta customer adding an internal app**, og klikk på **Finish**

2. **Kopier SAML-verdiene fra Okta**

   Finn det aktive sertifikatet under **SAML Signing Certificates** på applikasjonens fane **Sign On**:
   - Klikk på **Actions** > **View IdP metadata**, og kopier **Påloggings-URL** (Identity Provider Single Sign-On URL) og **Utsteder** (Identity Provider Issuer)
   - Klikk på **Actions** > **Download certificate**, åpne filen `.cert` i et tekstredigeringsprogram, og kopier innholdet

3. **Opprett leverandøren i OneUptime**

   Gå til **Prosjektinnstillinger** > **Sikkerhet** > **SSO**, klikk på **Legg til SAML-leverandør**, og fyll ut:
   - **Navn**: et beskrivende navn (f.eks. `Okta SAML`)
   - **Påloggings-URL** og **Utsteder**: verdiene fra Okta
   - **Offentlig sertifikat**: sertifikatet, inkludert linjene `BEGIN CERTIFICATE` og `END CERTIFICATE`
   - **Signaturmetode** og **Digest-metode**: allerede angitt under **Flere felt** (`RSA-SHA256` og `SHA256`)

   Lagre, og kopier **Identifikator (Entity ID)** og **Svar-URL (Assertion Consumer Service-URL)** fra dialogen som åpnes.

4. **Gi Okta URL-ene til OneUptime**

   For applikasjonen fra Okta Integration Network klikker du på **Edit** under **App Settings** på fanen **General**, og angir:
   - **OneUptime Project ID** og **OneUptime SSO Provider ID**: de to ID-ene i **Identifikator (Entity ID)** fra OneUptime, `https://oneuptime.com/<project-id>/<provider-id>`

   Klikk på **Save**, og kontroller at **Application username format** er `Email` på fanen **Sign On**.

   For din egen applikasjon klikker du på **Edit** under **SAML Settings** på fanen **General** og deretter på **Next**, og angir:
   - **Single sign-on URL**: **Svar-URL (Assertion Consumer Service-URL)** fra OneUptime
   - **Audience URI (SP Entity ID)**: **Identifikator (Entity ID)** fra OneUptime

   Legg eventuelt til attribute statements med navnene `firstName`, med verdien `user.firstName`, og `lastName`, med verdien `user.lastName`, slik at nye kontoer får personens navn. Klikk på **Next** og deretter på **Finish**.

5. **Tildel personer**

   Klikk på **Assign** > **Assign to People** eller **Assign to Groups** på fanen **Assignments**, velg hvem som skal få SSO-tilgang, klikk på **Assign** for hver, og deretter på **Done**.

6. **Slå på leverandøren, og test den**

   Rediger leverandøren i OneUptime og slå på **Aktivert**, åpne deretter lenken i kortet **SSO-påloggingslenke**, og velg leverandøren. Du skal bli sendt til påloggingssiden til Okta og tilbake til OneUptime.
:::
@tab Andre
SSO i OneUptime bruker SAML 2.0 og fungerer med alle kompatible identitetsleverandører:

:::steps
1. Hent **Påloggings-URL** (SSO-endepunktet), **Utsteder** (Entity ID) og **Offentlig sertifikat** (X.509-signeringssertifikatet) fra identitetsleverandøren din. Viser IdP-en din dem først når det finnes en applikasjon, oppretter du applikasjonen med OneUptime-adressen din som midlertidige URL-er.
2. Opprett leverandøren i OneUptime med disse verdiene, og kopier **Identifikator (Entity ID)** og **Svar-URL (Assertion Consumer Service-URL)** fra dialogen **SSO-konfigurasjon** (eller via **Vis SSO-konfigurasjon**).
3. Sett **Assertion Consumer Service URL / Reply URL** og **Entity ID / Audience URI** til verdiene fra OneUptime i SAML-applikasjonen hos identitetsleverandøren din, og sett **Name ID Format** til e-postadresse.
4. **Signaturmetode** (`RSA-SHA256`) og **Digest-metode** (`SHA256`) er allerede angitt under **Flere felt**; de er bare et notat til deg, siden hvert svar selv sier hvordan det er signert
5. Slå på **Aktivert** for leverandøren, og test den med lenken i kortet **SSO-påloggingslenke**.
:::
:::

## OpenID Connect (OIDC)

Et prosjekt kan også logge inn via en OpenID Connect-leverandør, for eksempel Google Workspace, Okta, Microsoft Entra ID, Auth0 eller Keycloak. Du trenger tillatelse til å legge til OIDC-leverandører (**Prosjekteier**, **Prosjektadministrator** eller **Create Project OIDC**) og på OneUptime Cloud planen **Scale**.

:::steps
1. Registrer en app (en OIDC-klient) hos identitetsleverandøren din som får bruke authorization code-flyten med PKCE, og kopier **Utsteder-URL**, **Klient-ID** og **Klienthemmelighet**.
2. Gå til **Prosjektinnstillinger** > **Sikkerhet** > **SSO** i OneUptime. Klikk på **Legg til OIDC-leverandør** under SAML-leverandørene.
3. Skriv inn et **Navn** (det personer ser på påloggingssiden), **Utsteder-URL**, **Klient-ID** og **Klienthemmelighet**. Du kan også lime inn oppdagelses-URL-en til leverandøren i **Utsteder-URL** i stedet.
4. I steget **Pålogging** starter **Team** med medlemsteamet i prosjektet: personer som logger inn for første gang, blir med i disse teamene. Resten er allerede fylt ut under **Flere felt**: **Oppdagelses-URL** (utstederen etterfulgt av `/.well-known/openid-configuration`), **Omfang** (`openid email profile`), kravnavnene `email` og `name` og en beskrivelse ("Sign in with" og navnet). Endre dem bare hvis leverandøren din krever det. Bare team du selv kunne invitert noen til, godtas: et team som gir mer tilgang enn du har, nevnes under **Team**.
5. Lagre. Dialogen **OIDC-konfigurasjon** åpnes med **Redirect URI**: legg den til i appens tillatte redirect-URI-er. En ny leverandør starter avslått, så rediger den etterpå og slå på **Aktivert**.
6. Åpne lenken i kortet **SSO-påloggingslenke**, og velg leverandøren for å logge inn via den før du krever SSO for prosjektet.
:::

## E-postadresser identitetsleverandøren din ikke har bekreftet

En pålogging med OpenID Connect finner personens OneUptime-konto ut fra e-postadressen identitetsleverandøren din sender, og kan opprette en konto med den adressen. Noen leverandører lar folk sette en adresse på sin egen konto uten å bevise at den er deres, og sier det i standardclaimen `email_verified`. Derfor logger ikke OneUptime på noen med en adresse leverandøren din sier at den ikke har bekreftet: noen kunne ha satt en annen persons adresse på kontoen sin for å logge på som vedkommende.

| `email_verified` | Påloggingen |
| --- | --- |
| `true`, eller `"true"` og `1` | Går videre |
| Ikke sendt, slik Microsoft Entra ID og AD FS gjør | Går videre |
| `false`, eller `"false"` og `0` | Avvises |
| Alt annet, for eksempel `"yes"` | Avvises: OneUptime kan ikke avgjøre det |

- Regelen gjelder for alle kontoer, på nettet og i mobilappen: en som finnes, også en administrators, og en som påloggingen ville opprette. En avvist pålogging oppretter ingen konto, legger ingen til i et team, godtar ingen invitasjon og sender ingen e-post.
- OneUptime leser `email_verified` der adressen kom fra, ID-tokenet eller userinfo-endepunktet, og bare når adressen er claimen `email`. En leverandør som er satt opp til å sende adressen i en annen claim, for eksempel `preferred_username` eller `upn`, logger på folk som før, så bruk en claim folkene dine ikke kan endre selv.
- Personen ser "Your identity provider did not confirm your email address." og blir bedt om å bekrefte adressen sin hos identitetsleverandøren din, eller be deg merke den som bekreftet der, og deretter logge på igjen. Mobilappen viser `provider_email_not_verified` med det samme rådet. Når en konto har adressen, registrerer revisjonsloggene til prosjektene dens forsøket som en mislykket pålogging.
- SAML-leverandører leser ikke `email_verified`, og det gjør heller ikke OpenID Connect-leverandørene til statussider, dashbord og skjemaer, som logger på folk som sine egne private brukere.

Leverandører som bekrefter adressene de sender, for eksempel Google og Okta, logger på folk som før. authentik og Keycloak kan trenge en endring:

:::tabs
@tab authentik
authentik 2025.10 og nyere sender `email_verified` som `false` for alle med standard-scope-mappingen for `email`, så ingen logger på gjennom authentik før du erstatter den mappingen, slik authentiks veiledning [Verify email addresses](https://docs.goauthentik.io/add-secure-apps/providers/oauth2/verify-email-address/) beskriver:

1. Under **Customization** > **Property Mappings** klikker du på **New Property Mapping**, velger **Scope Mapping** og klikker på **Next**.
2. Gi mappingen et navn, sett **Scope name** til `email`, skriv inn **Expression** fra veiledningen som passer til hvordan adressene til folkene dine bekreftes, og klikk på **Finish**.
3. Åpne leverandøren til applikasjonen din, erstatt standardmappingen for `email` i **Scopes** med din, og lagre leverandøren.

Ikke send `true` for alle adresser så lenge folk kan endre sin egen adresse i authentik: mappingen ville da gå god for enhver adresse noen setter på kontoen sin. Versjoner før 2025.10 sender `true` for alle adresser, så ikke la folk endre sin egen adresse der.
@tab Keycloak
Keycloak sender `email_verified` som `false` for folk som har en adresse den ikke har bekreftet: folk en administrator har opprettet med **Email verified** av, og folk som har registrert seg eller endret adressen sin mens **Verify email** var av.

- For å få dem til å bekrefte den slår du på **Verify email** under **Realm settings** > **Login** > **Email settings**. Keycloak ber da hver av dem bekrefte adressen sin med en e-post neste gang de logger på, så realmen trenger en e-postserver som er satt opp.
- For å gå god for én persons adresse selv slår du på **Email verified** på siden til vedkommende i Keycloak og klikker på **Save**.
- For folk fra LDAP eller Active Directory slår du på **Trust Email** under **Advanced settings** på leverandøren i **User federation**. Keycloak merker da en adresse som bekreftet når den importerer personen: slå på **Email verified** for folkene den importerte før.
:::

## Logg også ut av identitetsleverandøren

Når man logger ut av OneUptime, forblir man pålogget hos identitetsleverandøren, så på en delt datamaskin, som en NOC-skjerm eller en kiosk, kommer den neste som velger leverandøren på påloggingssiden, inn som den som gikk. Slå på **Logg også ut av identitetsleverandøren** under **Flere felt** på en SAML- eller OIDC-leverandør for å avslutte økten hos leverandøren når noen logger ut av OneUptime. Den er slått av som standard: På en personlig bærbar ville den også logge personen ut av alle andre apper som bruker leverandøren. Den gjelder for personer som logger inn i en nettleser etter at den er slått på; mobilappen logger bare ut av OneUptime.

:::tabs
@tab SAML
Skriv inn utloggings-URL-en til identitetsleverandøren din som leverandørens **Utloggings-URL** under **Flere felt**: Uten den kan bryteren ikke slås på. Gi deretter identitetsleverandøren **Single Logout-URL** fra dialogen **SSO-konfigurasjon** og sertifikatet som OneUptime signerer utloggingsforespørslene sine med, via **Last ned signeringssertifikat** i samme dialog.

| Identitetsleverandør | Utloggings-URL | Hvor Single Logout-URL-en og sertifikatet skal |
| --- | --- | --- |
| Okta | **Identity Provider Single Logout URL**, under **View SAML setup instructions** på fanen **Sign On** | Rediger **SAML Settings** på fanen **General**, klikk på **Show Advanced Settings**, og velg **Allow application to initiate Single Logout**. Sett **Single Logout URL** til Single Logout-URL-en og **SP Issuer** til identifikatoren (Entity ID), og last opp sertifikatet som **Signature Certificate**. |
| Microsoft Entra ID | **Logout URL**, under **Set up OneUptime** | Sett **Logout Url (Optional)** i **Basic SAML Configuration** til Single Logout-URL-en. Entra ID trenger ikke noe sertifikat. |
| Keycloak | Realmens SAML-endepunkt, det samme som påloggings-URL-en | Sett **Logout Service Redirect Binding URL** på klientens fane **Advanced** til Single Logout-URL-en. La **Front channel logout** være slått på. Keycloak trenger ikke noe sertifikat så lenge **Client signature required** er slått av, som satt opp ovenfor. |

Etter en utlogging der sender identitetsleverandøren nettleseren tilbake til Single Logout-URL-en, som åpner påloggingssiden eller sier at identitetsleverandøren ikke bekreftet utloggingen. Når personen logger ut hos identitetsleverandøren eller av en annen app som bruker den, logger en identitetsleverandør som sender utloggingsforespørsler til appene sine, slik Keycloak og Microsoft Entra ID gjør, også personen ut av OneUptime. OneUptime tar bare imot en forespørsel som identitetsleverandøren har signert.
@tab OpenID Connect
Nettleseren går til leverandørens egen utlogging så snart OneUptime har logget den ut, og leverandøren sender den tilbake til påloggingssiden til OneUptime. Registrer den siden hos leverandøren din: Dialogen **OIDC-konfigurasjon** viser den som omdirigerings-URI etter utlogging, som leverandører kaller en post-logout redirect URI. En leverandør med et oppdagelsesdokument som ikke nevner noe `end_session_endpoint`, som Google, kan ikke slå den på.

| Identitetsleverandør | Hvor omdirigerings-URI-en etter utlogging registreres |
| --- | --- |
| Okta | Klikk på **Edit** i **General Settings** på fanen **General** i appintegrasjonen, og legg den til i **Sign-out redirect URIs**. |
| Microsoft Entra ID | Legg den til i appregistreringens **Authentication** under **Redirect URIs** for plattformen **Web**. **Front-channel logout URL** er en annen innstilling, som OneUptime ikke bruker. |
| Auth0 | Legg den til i applikasjonens **Settings** under **Allowed Logout URLs**. En tenant som ble opprettet før 14. november 2023, må også ha **RP-Initiated Logout End Session Endpoint Discovery** slått på i **Advanced**-innstillingene, slik at oppdagelsesdokumentet nevner et `end_session_endpoint`. |
| Keycloak | Legg den til i klientens innstillinger under **Valid post logout redirect URIs** (Keycloak 19 og nyere). |

En leverandør der den ikke er registrert, viser sin egen feilside etter at noen har logget ut av OneUptime, i stedet for å sende dem tilbake; de er logget ut av OneUptime likevel.
:::

## Logge på igjen for å bekrefte at det er deg

Før noen endrer hvordan de logger på, eller sletter kontoen sin, ber OneUptime dem om å [bekrefte at det er dem](/docs/introduction/your-account#bekreft-at-det-er-deg). Den som bare logger på via identitetsleverandøren din, uten passord eller passnøkkel i OneUptime, bekrefter med **Logg på igjen**: OneUptime sender personen til leverandøren og ber den få personen til å logge på igjen. Det teller bare når leverandøren sier at personen logget på i det øyeblikket eller senere, med ett minutts slingringsmonn for de to klokkene. En leverandør som logger personen rett på igjen med en økt den allerede har, eller ikke sier når personen logget på, bekrefter ingenting, og personen får beskjed om å be deg endre det.

:::tabs
@tab SAML
OneUptime sender `ForceAuthn="true"` og leser når personen logget på fra assertionens `AuthnInstant`.

| Identitetsleverandør | Hva du skal stille inn |
| --- | --- |
| Okta | Rediger **SAML Settings** på fanen **General**, klikk på **Show Advanced Settings**, og sett **Honor Force Authentication** til **Yes**. Står den på **No**, ignorerer Okta forespørselen. OneUptime minner deg på dette ved siden av en Okta-leverandør. |
| Microsoft Entra ID | Ingenting: Entra ID følger forespørselen, og dens `AuthnInstant` er når personen logget på. |
| Keycloak | Ingenting: Keycloak følger forespørselen, men 26.8.2 og eldre kan hoppe over den når påloggingen startes på nytt på Keycloaks påloggingsside, noe 26.8.3 og 27.0.0 retter. Dens `AuthnInstant` er når den svarer, ikke når personen logget på, så OneUptime kan ikke kontrollere at Keycloak ba dem logge på igjen, og sier det ved siden av leverandøren. Koble til Keycloak via OpenID Connect for en kontroll OneUptime gjør selv. |
| Google Workspace | Ingenting å stille inn. Google sier ikke om den følger forespørselen. Dens `AuthnInstant` er når personen sist logget på Google, så den som fortsatt er logget på Google, logger først av Google. |
@tab OpenID Connect
OneUptime sender `prompt=login` og `max_age=0`, eller bare `prompt=login` til Microsoft Entra ID, og leser når personen logget på fra ID-tokenets `auth_time`.

| Identitetsleverandør | Hva du skal stille inn |
| --- | --- |
| Okta | Ingenting: Okta følger begge og sender alltid `auth_time`. |
| Microsoft Entra ID | Klikk på **Add optional claim** i appregistreringens **Token configuration**, velg **ID**, og legg til `auth_time`: Entra ID sender den bare som en valgfri claim. Den følger `prompt=login`. OneUptime sender den ikke `max_age`, som Microsoft ikke dokumenterer, og som ifølge rapporter får Entra ID til å svare med et ID-token som allerede er utløpt. |
| Keycloak | Behold klientomfanget `basic` på klienten: det inneholder `auth_time`. Keycloak 25 og nyere gir alle klienter dette omfanget. |
| Google Workspace | Slå på **Session age claims** for OAuth-klienten under **Google Auth Platform** > **Settings** > **Advanced Settings**; appen må være publisert og verifisert. Google godtar ingen av forespørslene, så OneUptime ber den i stedet om `auth_time`, og den som fortsatt er logget på Google, logger først av Google. |
:::

## Roller og team for SSO-brukere

OneUptime overtar ikke roller eller grupper fra identitetsleverandøren din. Hva en person kan gjøre, følger av teamene vedkommende er med i: en leverandør legger nye personer til i sine **Team**, og du administrerer team og tillatelsene deres i OneUptime, slik [Brukere, team og tillatelser](/docs/permissions/index) beskriver. Bruk [SCIM](/docs/identity/scim) for å holde teammedlemskap i takt med identitetsleverandøren din. Hvert team noen blir med i når de logger på, registreres på teamets side **Revisjonslogger** som en endring gjort av personen som logget på.

Teamene til en leverandør avgjør hva personene som logger inn med den, kan gjøre, så en leverandør lagres bare med team som den som lagrer den, kunne invitert noen til. Hver lagring kontrollerer dem på nytt: en leverandør der teamene gir mer tilgang enn du har, kan bare endres av noen som har tilgang som dekker dem, for eksempel en Prosjekteier. Leverandører som ble lagret før denne kontrollen, fortsetter å logge personer inn i teamene sine. Alle som får redigere en leverandør, kan fortsatt slå den av, slik at den kan stoppes umiddelbart.

## Domener

**Logg inn med SSO** ber om en e-postadresse og tilbyr leverandørene som betjener domenet til adressen. Den leser ingen konto: en adresse med konto i prosjektet ditt og en adresse helt uten konto får samme svar, så siden sier ingenting om hvem som har konto. For å bli tilbudt der oppgir en leverandør domenene den betjener:

1. Legg til domenet ditt under **Prosjektinnstillinger** > **Avansert** > **Domener**, klikk på **Verifiser domene** i raden, og legg TXT-posten som vises, til DNS-en for domenet. Så snart posten er funnet, er domenet verifisert.
2. Rediger leverandøren, og velg domenet under **Domener** i trinnet **Pålogging**. Bare prosjektets verifiserte domener vises.

**Logg inn med SSO** tilbyr deretter leverandøren til alle adresser på det domenet, uansett hvem som skriver dem. Domenet må stemme nøyaktig: `acme.com` dekker ikke `eu.acme.com`, så legg til hvert domene folk logger på med.

Leverandører som ble satt opp før domener fantes, fikk prosjektets verifiserte domener da OneUptime ble oppgradert: hvert domene prosjektet hadde verifisert, med mindre et annet prosjekt også hadde verifisert det. Velg et slikt domene selv hvis det er ditt. Et domene som ble lagt til, men aldri verifisert, ble ikke gitt til noen leverandør.

En leverandør som ikke oppgir noe verifisert domene, tilbys ikke til noen der. Kolonnen **Domener** viser **Ingen verifisert domene**, og et varsel over leverandørene dine nevner den og sier hva du skal gjøre. Så lenge prosjektet ikke har noe verifisert domene, åpner **Verifiser et domene** i varselet **Domener**.

Den som har e-posten på et annet domene, for eksempel en innleid konsulent, finner heller ingen leverandør der. Del prosjektets SSO-påloggingslenke med vedkommende: kopier den fra kortet **SSO-påloggingslenke** under leverandørene dine. Den viser prosjektets leverandører og ber ikke om noen e-postadresse, så den sier ingenting om hvem som har en konto. En pålogging som starter hos identitetsleverandøren din, fungerer også, uansett domene.

## Krev SSO for prosjektet ditt

En oppsatt leverandør hindrer ingen i å logge inn med passord. For å gjøre SSO til den eneste veien inn i prosjektet bruker du bryteren **Krev SSO for å logge på** under **Prosjektinnstillinger** > **Sikkerhet** > **SSO**, under leverandørene dine:

:::steps
1. Test leverandøren din først med lenken i kortet **SSO-påloggingslenke**.
2. Slå på **Krev SSO for å logge på**. OneUptime spør før noe lagres: fra da av må alle i prosjektet, også du, logge inn med SSO for å åpne det, og alle som er logget inn med passord, er utestengt fra prosjektet til de logger inn med SSO.
3. Klikk på **Krev SSO** for å bekrefte. Bryteren lagres med en gang; det finnes ingen egen lagreknapp.
:::

For å slå på **Krev SSO for å logge på** trengs en leverandør som logger personer inn i prosjektet: en av prosjektets egne SAML- eller OIDC-leverandører som er slått på, eller en global leverandør som er slått på og logger personer inn i prosjektet. Uten en slik avviser OneUptime og ber deg først slå på en leverandør for prosjektet og teste den. Velger du en leverandør som prosjektet krever, må det være en av disse, og det samme spørres om når du senere krever en annen leverandør.

En lagring som sender **Krev SSO for å logge på** som slått på mens det allerede er slått på, eller som nevner leverandøren prosjektet allerede krever, kontrolleres på samme måte — API-et, Terraform og andre verktøy sender ofte alle innstillingene ved hver lagring. Så lenge prosjektet ikke har noen leverandør som logger personer inn, eller den påkrevde leverandøren er slått av siden, avvises en slik lagring derfor med de samme ordene, uansett hva annet den endrer: slå først på en leverandør, krev en annen, eller slå av **Krev SSO for å logge på**.

Et nytt prosjekt følger samme regel. Det har ingen egen leverandør ennå, så å opprette det med **Krev SSO for å logge på** allerede slått på — det kan bare en master-admin — krever en global leverandør som er slått på og logger personer inn i alle prosjekter, og uten en slik avvises det med de samme ordene. Opprett prosjektet, sett opp og test leverandøren, og slå deretter på bryteren.

Så lenge hele serveren krever SSO (**Admin** > **Innstillinger** > **Enkel pålogging** > **Krev SSO for å logge på**), krever det å opprette et hvilket som helst prosjekt også en slik global leverandør, ellers kunne ingen, heller ikke den som oppretter det, åpne prosjektet. Uten en slik avvises opprettelsen av et prosjekt, og meldingen ber en serveradministrator slå på en. Master-admins kan fortsatt opprette prosjekter.

Å slå av **Krev SSO for å logge på** lagres så snart du slår om bryteren, og slipper medlemmer inn med passordet sitt med en gang — med mindre noen slår den på igjen i akkurat det øyeblikket; da kan en appserver bruke opptil ett minutt på å følge etter. Prosjekteiere, Prosjektadministratorer og medlemmer med tillatelsen **Edit Project** kan endre den; alle andre ser bryteren låst, sammen med tillatelsen de ville trengt.

> [!NOTE]
> På OneUptime Cloud krever det planen **Scale** å kreve SSO, mens det fungerer på alle planer å slå det av. Under Scale viser **Prosjektinnstillinger** > **Sikkerhet** > **SSO** planens oppgraderingstilbud; et prosjekt som en Scale-prøveperiode etterlot med krav om SSO, finner også **Krev SSO for å logge på** der, under tilbudet, slik at det kan slås av. Å slå det på igjen krever **Scale**.

### Styr påloggingen til brukerne dine med SSO

Å kreve SSO holder prosjektets data bak identitetsleverandøren din, men brukerne dine kan fortsatt sette opp passord, passnøkler og tofaktorautentisering i OneUptime, noe prosjektet ditt aldri ber om. Så lenge **Krev SSO for å logge på** er slått på, hindrer en andre bryter under den, **Styr pålogging med SSO**, dette. På OneUptime Cloud blir de likevel bedt om tofaktorautentisering, én gang for hver leverandør som logger dem inn.

En persons pålogging styres av SSO når alle prosjektene vedkommende hører til, inkludert alle prosjekter vedkommende er invitert til, krever SSO og har **Styr pålogging med SSO** slått på. Vedkommende kan da ikke sette opp passord, passnøkkel, sikkerhetsnøkkel, autentiseringsapp, reservekoder eller tofaktorautentisering, **Glemt passord?** sender ingen lenke, og vedkommendes **Brukerprofil** viser identitetsleverandøren i stedet for å tilby disse innstillingene. Ingenting ved påloggingen endres: Et passord vedkommende allerede har, logger fortsatt vedkommende på OneUptime, og prosjektet ditt ber om SSO som før.

Regelen sjekkes hver gang, så:

- **Noen i et prosjekt som ikke styrer påloggingen**: Så snart vedkommende er medlem av eller invitert til et prosjekt som ikke krever SSO eller ikke har **Styr pålogging med SSO** slått på, får vedkommende innstillingene sine tilbake, og vedkommendes **Brukerprofil** viser det prosjektet som grunnen. Forlater vedkommende det, styres påloggingen igjen. En konto kan høre til mange organisasjoner, så én organisasjon bestemmer aldri over en annens prosjekter.
- **Prosjekter med ulike leverandører**: Noen i to prosjekter som begge styrer påloggingen, hvert med sin egen identitetsleverandør, blir styrt, og profilen viser begge leverandørene.
- **Master-admins** beholder alltid sine egne innstillinger, med ett unntak: På en selvhostet installasjon som ikke kan sende e-post, mister den som er blitt master-admin etter registreringen, dem ved sin første pålogging med global SSO, og bør da angi et nytt passord.
- **Det folk har satt opp før**, blir beholdt, ubrukt av prosjektet ditt, til det blir fjernet: av Prosjekteierne i prosjektet ditt (se nedenfor), eller av en serveradministrator på personens side **Autentisering** i Admin Dashboard, med **Fjern påloggingsinnstillinger**. På en selvhostet installasjon som ikke kan sende e-post, fjerner personens første pålogging med global SSO, Google eller Microsoft det også. På OneUptime Cloud blir de likevel bedt om det andre steget, én gang for hver leverandør som logger dem inn: den som ikke lenger har en kode, ber en Prosjekteier om å fjerne innstillingene, eller skriver til support@oneuptime.com.

**Styr pålogging med SSO** lagres så snart du slår om bryteren, sletter ingenting, og slår du den av, får alle innstillingene sine tilbake med en gang. Den som kan endre **Krev SSO for å logge på**, kan endre den, på de samme planene. Når **Krev SSO for å logge på** er slått av, er den skjult og endrer ingenting.

### Fjerne det brukerne dine har lagret før

Mens **Styr pålogging med SSO** er slått på, ser Prosjekteierne i prosjektet ditt under den hvor mange av brukerne der som fortsatt har et passord eller tofaktorautentisering lagret i OneUptime. **Fjern påloggingsinnstillinger** sletter, etter å ha spurt, passordene deres med eventuelle lenker for tilbakestilling eller pålogging, passnøklene, sikkerhetsnøklene, autentiseringsappene og reservekodene, slår av tofaktorautentisering og avslutter øktene de logget på uten SSO. Det kan ikke angres.

En konto kan høre til mange organisasjoner, så du kan bare fjerne innstillingene til personene organisasjonen din har ansvar for. Organisasjonen din er prosjektene du eier: En persons innstillinger fjernes bare når alle prosjektene vedkommende hører til, inkludert alle prosjekter vedkommende er invitert til, er prosjekter du er **Prosjekteier** for, og har **Styr pålogging med SSO** slått på. Alle andre beholder innstillingene sine:

- noen som er medlem av eller invitert til et prosjekt du ikke eier, eller et prosjekt som ikke styrer pålogging med SSO;
- noen som bare er invitert til prosjektet ditt og ikke har blitt med ennå;
- master-admins, og deg selv: endre dine egne i **Brukerprofil**.

For å fjerne én person åpner du **Brukere**: Raden til hver person du kan fjerne, viser **Påloggingsinnstillinger lagret**, og **Fjern påloggingsinnstillinger** i menyen dens fjerner bare den personens, etter samme regel og etter et spørsmål som viser hva som fjernes.

Hver person som får innstillingene fjernet, får en e-post om hva som ble fjernet og at vedkommende nå logger på med SSO, og revisjonsloggene til prosjektene dine registrerer fjerningen som din. Bare en **Prosjekteier** kan fjerne, pålogget i dashbordet: aldri med en API-nøkkel. Når du fjerner, blir du først bedt om å [bekrefte at det er deg](/docs/introduction/your-account#bekreft-at-det-er-deg).

## Slå av eller slette en leverandør

| Hva du endrer | Personer som logget inn med leverandøren |
| --- | --- |
| Slå den av eller slette den | Logger inn med SSO på nytt ved neste forespørsel, der SSO kreves |
| Et nytt sertifikat eller klienthemmelighet, andre URL-er, et nytt navn eller andre team | Forblir innlogget |
| Slå den på | Kan logge inn med den med en gang |

Å slå av eller slette en SAML- eller OIDC-leverandør avslutter påloggingene den har gitt. I et prosjekt som krever SSO, selv eller fordi hele serveren gjør det:

- Alle som logget inn med den, må logge inn med SSO på nytt ved neste forespørsel, og sidene de har åpne, slutter umiddelbart å få liveoppdateringer.
- En MCP-klient som noen koblet til etter å ha logget inn med den, slutter å virke i prosjektet. Koble den til igjen etter å ha logget inn med SSO.
- Å slå på leverandøren igjen henter ikke tilbake disse påloggingene: personene logger inn med den på nytt.

Å endre alt annet ved en leverandør holder alle innlogget: et nytt sertifikat eller klienthemmelighet, andre URL-er, et nytt navn eller andre team. Påloggingene ble kontrollert da de ble gitt, og neste pålogging bruker de nye innstillingene.

Så lenge prosjektet krever SSO, holder OneUptime en vei inn åpen: du kan ikke slå av eller slette den siste leverandøren personer kan logge inn i prosjektet med — globale leverandører som logger personer inn i det, medregnet — eller leverandøren prosjektet krever. Slå først av **Krev SSO for å logge på**.

Å slå på en leverandør lar personer logge inn med den med en gang.

Når hele serveren krever SSO (**Admin** > **Innstillinger** > **Enkel pålogging** > **Krev SSO for å logge på**), beholder hvert prosjekt en vei inn på samme måte, også et prosjekt som ikke selv krever SSO: slå først på en annen leverandør for det.

Globale leverandører følger samme regel: en endring av en global leverandør eller prosjektene som er knyttet til den, som ville etterlate et prosjekt som krever SSO uten leverandør, avvises og nevner prosjektet. Se [Global SSO](/docs/identity/global-sso#slå-av-eller-slette-en-leverandør).

Der verken prosjektet eller serveren krever SSO, stopper det nye pålogginger med leverandøren å slå den av. Personer som allerede er logget inn, forblir innlogget, akkurat som personer som logget inn med passord.

## Leverandører under planen Scale

En SAML- eller OIDC-leverandør som et prosjekt fortsatt har, fortsetter å logge personer inn etter at en Scale-prøveperiode slutter eller planen nedgraderes. Derfor viser siden **SSO** under Scale prosjektets leverandører under oppgraderingstilbudet (**SAML-leverandører som fortsatt er satt opp**, **OIDC-leverandører som fortsatt er satt opp**):

- **Slå av** stopper en leverandør med en gang. OneUptime spør først.
- **Slett** fjerner den.

Å legge til en leverandør, endre en eller slå den på igjen krever **Scale**. Hvem som kan gjøre hva, er det samme som med Scale: å slå av en leverandør krever tillatelse til å redigere den, å slette den krever tillatelse til å slette den.

Så lenge prosjektet fortsatt krever SSO, viser siden **SSO** også **Krev SSO for å logge på**: slå det av før du slår av den siste leverandøren. Inntil da kan ikke den siste leverandøren personer kan logge inn med, slås av eller slettes, slik at ingen blir utestengt fra prosjektet.

Siden **Enkel pålogging** for en statusside viser statussidens egne leverandører på samme måte, på fanene **SAML** og **OIDC**. Så lenge statussiden fortsatt krever SSO, viser begge fanene også **Krev SSO for å logge på**: slå det av før du slår av leverandørene, ellers kan de private brukerne ikke logge inn i det hele tatt.

## Feilsøking

:::details "SSO Config not found"
Leverandøren er slått av, eller lenken gjelder en leverandør som ikke finnes lenger. En ny leverandør starter avslått: rediger den og slå på **Aktivert**.
:::

:::details "No teams added."
Personen er ikke med i prosjektet ennå, og leverandøren har ingen **Team** å legge vedkommende til i. Rediger leverandøren og velg minst ett team, for eksempel medlemsteamet i prosjektet.
:::

:::details "Issuer URL does not match"
Issuer i assertionen fra IdP-en din er ikke leverandørens **Utsteder**. Kopier den på nytt fra IdP-en — realm-URL-en i Keycloak, **Microsoft Entra Identifier** eller Identity Provider Issuer i Okta — slik at de to samsvarer nøyaktig.
:::

:::details "SAML Audience does not match"
Svarets audience er ikke denne leverandørens **Identifikator (Entity ID)**: IdP-en din laget svaret for en annen applikasjon. Sett applikasjonens entity ID i IdP-en din til **Identifikator (Entity ID)** fra **Vis SSO-konfigurasjon** – **Client ID** i Keycloak, **Identifier (Entity ID)** i Entra ID, **Audience URI (SP Entity ID)** i Okta. En IdP som er satt opp med bare OneUptimes adresse som entity ID, for eksempel `https://oneuptime.com`, fortsetter å virke.
:::

:::details "SAML Recipient does not match"
Svarets recipient er ikke denne leverandørens **Svar-URL**: svaret ble sendt til en annen adresse. Sett applikasjonens reply URL i IdP-en din til **Svar-URL (Assertion Consumer Service-URL)** fra **Vis SSO-konfigurasjon** – **Assertion Consumer Service POST Binding URL** i Keycloak, **Reply URL (Assertion Consumer Service URL)** i Entra ID, **Single sign-on URL** i Okta. "SAML Destination does not match" har samme årsak og samme løsning.
:::

:::details "SAML response has expired"
Svaret kom fram til OneUptime senere enn IdP-en din tillater, eller mer enn 10 minutter etter at det ble utstedt: logg inn på nytt. Skjer det igjen og igjen, går klokken i IdP-en din eller på OneUptime-serveren feil; OneUptime tillater at de er 3 minutter fra hverandre. "SAML response is not valid yet" er samme problem den andre veien.
:::

:::details "SAML response was already used"
Hvert svar fra IdP-en din logger inn bare én gang. Går du tilbake i nettleseren etter innloggingen, eller laster du inn på nytt siden IdP-en din sendte deg gjennom, sendes det samme svaret på nytt: logg inn på nytt, fra OneUptime eller fra IdP-en din.
:::

:::details "This account is linked to someone else."
Microsoft Entra ID logget inn en person med e-postadressen til en konto som gjennom denne leverandøren er knyttet til en annen objekt-ID: en annen person har adressen i Entra ID nå, eller Entra ID-kontoen til personen ble opprettet på nytt. OneUptime avviser påloggingen, slik at den som får adressen neste gang, ikke kan bruke kontoen. Hvis kontoen tilhører personen, fjerner du vedkommende fra prosjektet og legger vedkommende til igjen: ved neste pålogging knyttes kontoen til den nye objekt-ID-en.
:::

:::details "Your identity provider did not confirm your email address."
OpenID Connect-leverandøren din sendte `email_verified` som `false`, eller som noe som verken er true eller false, så OneUptime logget ikke på noen. Få adressen bekreftet hos identitetsleverandøren din, eller merk den som bekreftet der, og logg på igjen. [E-postadresser identitetsleverandøren din ikke har bekreftet](#e-postadresser-identitetsleverandøren-din-ikke-har-bekreftet) sier hva du skal endre i authentik og Keycloak.
:::

:::details Påloggingen mislykkes med en signatur- eller sertifikatfeil
Lim inn IdP-ens gjeldende signeringssertifikat i **Offentlig sertifikat**, inkludert linjene `BEGIN CERTIFICATE` og `END CERTIFICATE`. For Entra ID laster du ned sertifikatet i formatet **Base64**, ikke det rå; for Okta det aktive signeringssertifikatet; for Keycloak sertifikatet fra riktig realm.
:::

:::details "Encrypted SAML Responses are not supported"
OneUptime dekrypterer ikke assertions. Slå av kryptering av assertions for applikasjonen i IdP-en din, slik at den sender en ukryptert, signert assertion.
:::

:::details "SAML response did not include a valid email address"
OneUptime leser e-postadressen fra Name ID. Sett Name ID til brukerens e-post: **Name ID Format** `email` med **Force Name ID Format** i Keycloak, **Unique User Identifier (Name ID)** i Entra ID, eller **Name ID format** `EmailAddress` og **Application username** `Email` i Okta. Adressen må samsvare med personens OneUptime-konto.
:::

:::details Entra ID: AADSTS700016
**Identifier (Entity ID)** i Entra ID samsvarer ikke med OneUptimes. Kopier den på nytt fra **Vis SSO-konfigurasjon**; de to verdiene må være identiske.
:::

:::details Okta: 404 eller en audience som ikke samsvarer
**Single sign-on URL** i Okta må være nøyaktig OneUptimes **Svar-URL**, og **Audience URI** nøyaktig OneUptimes **Identifikator (Entity ID)**. Kontroller at begge har erstattet de midlertidige verdiene.
:::

:::details Brukeren er ikke tildelt applikasjonen
Entra ID og Okta logger bare inn personer som er tildelt applikasjonen. Tildel brukeren eller en gruppe vedkommende er med i.
:::

:::details Keycloak: omdirigeringsløkke
Kontroller at **Valid Redirect URIs** og **Assertion Consumer Service POST Binding URL** er angitt som ovenfor, på klienten i riktig realm.
:::

## Neste steg

:::cards
- [Global SSO](/docs/identity/global-sso): Én identitetsleverandør for alle prosjekter på en selvhostet instans.
- [SCIM](/docs/identity/scim): La identitetsleverandøren din legge til og fjerne personer automatisk.
- [Brukere, team og tillatelser](/docs/permissions/index): Hva teamene nye personer blir med i, gir dem lov til.
:::
