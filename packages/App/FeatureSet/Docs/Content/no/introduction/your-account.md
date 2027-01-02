# Kontoen din

Kontoen din er hvordan OneUptime kjenner deg: e-posten og passordet du logger inn med, navnet, tidssonen og språket ditt, og det som beskytter innloggingen din. Én konto kan høre til mange prosjekter, og disse innstillingene følger deg inn i hvert av dem. Hvordan OneUptime når deg, og når du varsles, stiller du inn i hvert prosjekt under **Brukerinnstillinger**.

```mermaid title="Det som hører til kontoen din, og det hvert prosjekt tar vare på for deg"
flowchart TB
    account["Kontoen din:<br/>innlogging og profil"] --> projectA["Prosjekt A"]
    account --> projectB["Prosjekt B"]
    projectA --> settingsA["Brukerinnstillinger i A:<br/>hvordan du varsles"]
    projectB --> settingsB["Brukerinnstillinger i B:<br/>hvordan du varsles"]
```

:::cards
- [Profilen din](#profilen-din): Navnet, e-posten, tidssonen, språket og bildet ditt.
- [Logg inn trygt](#logg-inn-trygt): Passordet ditt, innloggingslenker, passnøkler og tofaktorautentisering.
- [Prosjektene dine](#prosjektene-dine): Bytt prosjekt, opprett et, og godta invitasjoner.
- [Brukerinnstillinger](#det-hvert-prosjekt-tar-vare-på-for-deg): Hvordan OneUptime når deg i hvert prosjekt.
:::

## Brukermenyen

Klikk på bildet ditt øverst til høyre i dashbordet.

| Punkt | Hva det gjør |
| --- | --- |
| **Brukerprofil** | Åpner **Brukerprofil**: navnet, e-posten, tidssonen, språket og bildet ditt, og sikkerheten rundt innloggingen. |
| **Mine varsler og vaktplan** | Åpner **Brukerinnstillinger** for gjeldende prosjekt: hvordan OneUptime når deg og når du blir varslet på vakt. |
| **Admin-dashbord** | Åpner Admin Dashboard. Bare hovedadministratorer på en selvhostet installasjon ser det. |
| **Tema** | Velger dashbordets tema: **Lyst**, **Mørkt** eller **System**, som er lyst eller mørkt etter hvordan enheten din er stilt inn. |
| **Logg ut** | Logger deg ut, med en gang på alle OneUptime-servere. Der administratoren din har satt det opp, logger den deg også ut av identitetsleverandøren din. |

**Brukerprofil** har sin egen sidemeny. **Grunnleggende** inneholder **Oversikt** og **Profilbilde**. **Sikkerhet** og **Faresone** er slått sammen: klikk på tittelen til en del for å åpne den.

## Profilen din

:::steps
### Åpne profilen din

Klikk på bildet ditt øverst til høyre, og velg **Brukerprofil**. Siden **Oversikt** åpnes på kortet **Grunnleggende informasjon**: navnet, e-posten, tidssonen og språket ditt.

### Rediger opplysningene dine

Klikk på **Rediger Bruker**, og endre det du trenger:

- **E-post**: adressen du logger inn med. Endrer du den, sender OneUptime en lenke til den nye adressen, og adressen din endres når du åpner den i en nettleser der du er logget inn. Frem til da logger du inn med den nåværende, og **Avbryt endring** stopper endringen. En hovedadministrators egen adresse endres med en gang. Utløper lenken, sender **Send lenken på nytt** en ny. Hver gang adressen din endres, sender OneUptime en e-post til adressen du hadde.
- **Fullt navn**: navnet teamet ditt ser overalt i OneUptime.
- **Tidssone**: tidssonen dashbordet viser og leser tider i, og den som brukes for tidene i varslinger til deg.
- **Tidsformat**: **12 timer** (5:14 PM) eller **24 timer** (17:14), for alle tider dashbordet viser, også i diagrammene, og for tidene i varslinger til deg. **Automatisk (fra nettleseren din)**, standardvalget, følger nettleseren din i dashbordet, og varslinger bruker da 12 timer, bortsett fra de to som alltid har skrevet tidene sine med 24 timer: påminnelsen om en vakt og et trinn i en sikkerhetssak som ikke lenger holder.
- **Språk**: språket i dashbordet i alle nettlesere du logger inn i, og i vakttilkallingene dine. Ikke valgt: tilkallingene er på engelsk, og dashbordet følger nettleseren din.

Klikk på **Lagre endringer**.

### Legg til et bilde

Velg **Profilbilde**, klikk på **Update Profile Picture**, og last opp et bilde. Det vises i brukermenyen din og ved siden av navnet ditt i lister over personer.
:::

> [!NOTE]
> Første gang du logger inn i en nettleser, lagrer OneUptime nettleserens tidssone på profilen din. Logger du senere inn der nettleseren har en annen tidssone, spør dashbordet om det skal **Oppdater tidssone**. Lukk spørsmålet, så spør det ikke igjen for den tidssonen.

## Logg inn trygt

Utvid **Sikkerhet** i sidemenyen til **Brukerprofil**. Delen har fire sider.

| Side | Hva den brukes til |
| --- | --- |
| **Passordadministrasjon** | Angi et nytt passord. |
| **Passnøkler** | Logg inn uten passord, med fingeravtrykk, ansikt, skjermlås eller en sikkerhetsnøkkel. |
| **Tofaktorautentisering** | Be om et andre steg etter passordet eller en lenke på e-post: en kode fra en app, eller en sikkerhetsnøkkel. |
| **Aktive økter** | Se gjennom nettleserne og enhetene som er logget inn på kontoen din nå, tilbakekall en enkelt økt eller logg ut alle andre økter. |

### Bytt passord

:::steps
1. Åpne **Sikkerhet → Passordadministrasjon**.
2. Skriv inn det nye passordet i **Nytt passord** og igjen i **Bekreft passord**. Det må være minst 15 tegn langt og ikke forutsigbart, som et vanlig passord eller et gjentatt mønster: noen få ord som ikke har noe med hverandre å gjøre, fungerer godt. Sjekklisten under feltet krysser av hvert punkt mens du skriver.
3. Klikk på **Oppdater passord**.
:::

Et nytt passord logger alle enheter ut av kontoen din, og enhver tilbakestillingslenke eller innloggingslenke som allerede er sendt, slutter å virke. Det avbryter også en endring av adressen din der lenken ennå ikke er åpnet: var endringen din, gjør du den på nytt.

Alle sider som angir et passord, krever det samme: registrering, tilbakestillingslenken fra **Glemt passord?**, denne siden og en serveradministrators **Angi passord**. Et passord du anga før denne regelen, fortsetter å virke til du endrer det.

Inntil adressen til en ny konto er bekreftet, kan ingen logge inn med passordet. I nettleseren du registrerte deg i, bekrefter lenken i e-posten fra OneUptime den med en gang. I alle andre nettlesere ber siden om passordet du valgte: Skriv det inn, eller klikk på **Bekreft uten passord**, som fjerner det. Logger du først inn på en annen måte, for eksempel med Google, Microsoft, SSO eller en innloggingslenke, bekrefter det adressen din og fjerner også passordet, fordi noen andre kan ha valgt det. OneUptime sender deg en e-post når det skjer, og med **Glemt passord?** angir du et nytt. På en server som ikke kan sende e-post, virker passordet med en gang. Der fjernes det første gang du logger inn med Google, Microsoft eller serverens egen SSO, og med det kontoens passnøkler, tofaktorautentisering og tilkoblede MCP-klienter. Kontoen logges også ut alle andre steder, og en side forteller deg det. En innlogging med et prosjekts egen SSO fjerner ingenting.

### Legg til en passnøkkel

:::steps
1. Åpne **Sikkerhet → Passnøkler**, og klikk på **Legg til passnøkkel**.
2. Gi den et navn du kjenner igjen, for eksempel enheten eller passordbehandleren din, og klikk på **Opprett passnøkkel**.
3. Følg nettleserens melding for å lagre passnøkkelen.
:::

Neste gang velger du **Flere måter å logge inn på** → **Logg inn med en passnøkkel** på innloggingssiden.

### Logg inn med en lenke på e-post

Du kan logge inn med en lenke i stedet for passordet. Det er ingenting å sette opp.

:::steps
1. Velg **Flere måter å logge inn på** → **Send meg en innloggingslenke** på innloggingssiden.
2. Skriv inn e-postadressen din, og klikk på **Send meg en innloggingslenke**. Siden viser deretter **Sjekk e-posten din**.
3. Åpne lenken i e-posten, og klikk på **Logg inn**.
:::

Lenken virker én gang, i 15 minutter, og en nyere lenke erstatter den. Du kan åpne den på en annen enhet, og da er du logget inn der. Hvis du bruker tofaktorautentisering, ber OneUptime fortsatt om det andre steget ditt.

> [!NOTE]
> Hovedadministratorer på en selvhostet installasjon kan slå av innloggingslenker med **La folk logge inn med en lenke på e-post**, under **Admin Dashboard > Innstillinger > Autentisering**. Lenker som allerede er sendt, slutter da å virke. Så lenge serveren krever SSO, tilbyr innloggingssiden bare SSO.

### Slå på tofaktorautentisering

Tofaktorautentisering gjelder når du logger på med passordet ditt eller en lenke på e-post. Den slås først på når det andre trinnet ditt virker, så den ber aldri om et trinn du ikke har. På OneUptime Cloud ber også enkel pålogging om den, én gang for hver leverandør som logger deg inn.

:::steps
### Velg det andre trinnet

Åpne **Sikkerhet → Tofaktorautentisering** og klikk på **Aktiver tofaktorautentisering**. Velg **Autentiseringsapp** eller **Sikkerhetsnøkkel**, og klikk på **Fortsett**.

### Sett det opp

For en autentiseringsapp skanner du QR-koden med en app som 1Password, Google Authenticator eller Microsoft Authenticator, skriver inn den sekssifrede koden den viser, og klikker på **Bekreft og fullfør**. På en telefon trykker du på **Legg til i autentiseringsapp** i stedet for å skanne: appen åpnes med kontoen din fylt inn. En USB- eller NFC-nøkkel gir du et navn og følger nettleserens veiledning. Tofaktorautentisering er da slått på, og kortet viser **Aktivert**. Fra neste pålogging med passord eller en lenke på e-post ber OneUptime om det andre trinnet ditt.

### Ta vare på reservekodene dine

Første gang du legger til en app, en nøkkel eller en passnøkkel, viser OneUptime **Reservekodene dine**. Hver kode logger deg inn én gang hvis du mister appen eller nøkkelen. Kopier eller last dem ned, kryss av for at du har tatt vare på dem, og klikk på **Ferdig**.
:::

Har du allerede en app under **Autentiseringsapper** eller en nøkkel under **Sikkerhetsnøkler**, ber **Aktiver tofaktorautentisering** deg bare bekrefte. Så lenge den er slått på, kan ikke den siste appen, nøkkelen eller passnøkkelen din fjernes: Legg til en annen først, eller slå av tofaktorautentisering. Viser kortet **Oppsett mangler**, er tofaktorautentisering slått på uten at noe er satt opp, ofte fordi en administrator har krevd det: Klikk på **Fullfør oppsettet**, ellers blir du bedt om det ved neste pålogging.

### Sett opp tofaktorautentisering når du logger på

Når en administrator krever tofaktorautentisering og du ikke har satt opp noe ennå, ber neste pålogging med passord eller en lenke på e-post deg om å sette det opp før du slippes inn. Velg **Autentiseringsapp** eller **Sikkerhetsnøkkel**, og klikk på **Fortsett**:

- **Autentiseringsapp**: Skann QR-koden, skriv inn den sekssifrede koden appen viser, og klikk på **Bekreft og logg inn**. På en telefon trykker du på **Legg til i autentiseringsapp** i stedet for å skanne.
- **Sikkerhetsnøkkel**: Klikk på **Registrer sikkerhetsnøkkel**, og følg nettleserens veiledning. Berør en USB- eller NFC-nøkkel, eller bruk fingeravtrykk, ansikt eller skjermlås på telefonen eller datamaskinen.

Deretter viser OneUptime reservekodene dine én gang, og du er pålogget. Koder du har laget tidligere, slutter å virke. **Velg en annen måte** går tilbake til valget. En nettleser som ikke kan registrere en sikkerhetsnøkkel, for eksempel på en side uten HTTPS, tilbyr bare autentiseringsappen.

> [!TIP]
> Holder reservekodene på å ta slutt? **Generer nye koder** på samme side gir deg et nytt sett, og de gamle kodene slutter å virke med en gang.

### Når organisasjonen din styrer påloggingen din

På en server som krever enkel pålogging, logger du bare på gjennom organisasjonens identitetsleverandør, for eksempel Okta eller Microsoft Entra ID, og OneUptime setter ikke opp passord, passnøkkel eller tofaktorautentisering for deg. **Brukerprofil** har da ingen del som heter **Sikkerhet**, og **Oversikt** der viser leverandøren din under **Enkel pålogging**. Endre passordet og det andre trinnet hos identitetsleverandøren din. Det du har satt opp før, blir lagret: Det virker først igjen hvis serveren slutter å kreve enkel pålogging, med mindre en serveradministrator fjerner det, og da får du en e-post. Hovedadministratorer beholder sine egne innstillinger under **Sikkerhet**.

Det samme skjer når alle prosjektene du hører til, krever enkel pålogging og har **Styr pålogging med SSO** slått på. Et passord du allerede har, logger deg fortsatt på OneUptime, men alle prosjektene ber om SSO, så OneUptime setter ikke opp nytt passord, ny passnøkkel eller nytt andre trinn for deg:

- **Et prosjekt som ikke gjør det**: Så snart du er medlem av eller invitert til et prosjekt som ikke krever SSO eller ikke har **Styr pålogging med SSO** slått på, kommer delen **Sikkerhet** tilbake. **Oversikt** viser da disse prosjektene under **Enkel pålogging**, som grunnen til at innstillingene er dine. Forlater du det prosjektet, mister du dem igjen.
- **Prosjekter med ulike leverandører**: Styrer alle prosjektene dine påloggingen, hvert med sin egen identitetsleverandør, viser **Oversikt** hver leverandør.
- **Hovedadministratorer** beholder alltid sine egne innstillinger under **Sikkerhet**, med ett unntak: Er du på en server som ikke kan sende e-post, blitt hovedadministrator etter registreringen, fjerner den første påloggingen din med serverens egen SSO det du hadde satt opp. Angi da et nytt passord: Det er veien inn når leverandøren ikke virker.
- **Det du har satt opp før**, blir lagret, bortsett fra på en server som ikke kan sende e-post: Der fjerner den første påloggingen din med serverens egen SSO, Google eller Microsoft det, fordi noen andre kan ha satt det opp. En serveradministrator kan fjerne det, og det kan også en eier av alle prosjektene du hører til; du får en e-post når det skjer.

### Bekreft at det er deg

Noen endringer ber deg først bekrefte at det er deg, selv om du er pålogget, slik at ingen kan gjøre dem fra en nettleser der du er blitt værende pålogget. OneUptime spør før du:

- endrer e-postadressen eller passordet ditt;
- legger til eller fjerner en passnøkkel, en sikkerhetsnøkkel eller en autentiseringsapp;
- får nye reservekoder mens du fortsatt har ubrukte;
- slår av tofaktorautentisering;
- sletter kontoen din.

Dialogen **Bekreft at det er deg** ber om passordet ditt og, mens tofaktorautentisering er slått på, om det andre trinnet ditt: en kode fra autentiseringsappen, sikkerhetsnøkkelen din eller en av reservekodene dine. Hver kode fra en autentiseringsapp virker bare én gang: Har du nettopp logget på med en, må du vente på den neste. Med en passnøkkel klikker du i stedet på **Bruk en passnøkkel**. Logger du bare på med enkel pålogging, Google eller Microsoft, klikker du på **Logg på igjen**: OneUptime får identitetsleverandøren din til å be deg logge på igjen, og sender deg så tilbake til siden. Deretter blir endringen gjort. Logger du bare på med Vercel, som ikke kan bekrefte at det er deg, velger du i stedet **Logg på på en annen måte** og logger på med en lenke som sendes til e-posten din.

Når du har bekreftet, blir du ikke spurt igjen på 10 minutter i den nettleseren. Fem feil forsøk logger av den nettleseren, men låser aldri kontoen din: Logg på igjen, og prøv en gang til. OneUptime sender deg en e-post når det skjer, og hver gang en reservekode bekrefter at det er deg.

På en selvhostet server bekrefter hovedadministratorer på samme måte at det er dem, før de endrer hvordan noen andre logger på, sletter kontoen til noen andre, gjør noen til hovedadministrator, endrer serverens leverandører for enkel pålogging eller e-postinnstillinger, lar folk bli lagt til i team uten invitasjon, henter invitasjonslenken til noen som ikke har passord ennå, eller oppretter en hoved-API-nøkkel eller slår den på igjen. Hoved-API-nøkkelen kan ikke gjøre disse endringene.

Å logge på igjen teller bare når identitetsleverandøren din sier at du logget på etter at OneUptime sendte deg dit. Logger leverandøren deg på med en økt den allerede har, uten å be om passordet ditt, bekrefter det ingenting: Logg først av hos leverandøren, og klikk så på **Logg på igjen**. Der serveren din lar deg logge på med en lenke på e-post, gjør **Logg på på en annen måte** det i stedet. Hva OneUptime ber hver leverandør om, og hva en administrator kan endre når en ny pålogging ikke bekrefter noe:

| Leverandør | Hva OneUptime ber om | Når det ikke bekrefter noe |
| --- | --- | --- |
| SAML | `ForceAuthn="true"` og når du logget på (`AuthnInstant`) | Få leverandøren til å følge forespørselen, for eksempel med Honor Force Authentication i Okta. |
| OpenID Connect | `prompt=login` og `max_age=0` (Microsoft Entra ID: bare `prompt=login`), og når du logget på (`auth_time`) | Få leverandøren til å sende `auth_time`. I Microsoft Entra ID legger du det til i ID-tokenet som et valgfritt krav. |
| Google | Når du logget på (`auth_time`). Google kan ikke bes om å få deg til å logge på igjen. | Slå på Session age claims for serverens Google-påloggingsapp, som må være publisert og verifisert. |
| Microsoft | `prompt=login`, og når du logget på (`auth_time`) | Legg til `auth_time` i ID-tokenet til serverens Microsoft-påloggingsapp som et valgfritt krav. |
| Vercel | Ingenting: Vercel kan ikke bes om å få deg til å logge på igjen, og sier ikke når du logget på. | Det bekrefter aldri. Velg **Logg på på en annen måte** og logg på med en lenke som sendes til e-posten din, eller lag et passord med **Glemt passord?** og bekreft med det. |

Hva du skal stille inn i Okta, Microsoft Entra ID, Keycloak og Google Workspace, står på siden [SSO](/docs/identity/sso#logge-på-igjen-for-å-bekrefte-at-det-er-deg).

## Prosjektene dine

Du kan høre til så mange prosjekter du vil. Prosjektvelgeren øverst til venstre i dashbordet viser dem: velg ett for å bytte.

- **Opprett et prosjekt**: åpne prosjektvelgeren, og klikk på **Opprett nytt prosjekt**. På en selvhostet installasjon kan administratoren forbeholde oppretting av prosjekter for administratorer.
- **Godta en invitasjon**: når noen inviterer deg, viser klokken øverst til høyre den ventende invitasjonen og åpner **Prosjektinvitasjoner**. Der velger du **Godta** eller **Avvis**.
- **Forlat et prosjekt**: be noen som administrerer prosjektets brukere om å fjerne deg, med **Fjern fra prosjekt** på prosjektets side **Brukere**.

## Det hvert prosjekt tar vare på for deg

**Brukerinnstillinger**, til høyre i linjen under topplinjen, er bare dine, og hvert prosjekt har sine egne. Åpne dem i hvert prosjekt der du har vakt. De åpner på **Oppsettsjekkliste** så lenge noe gjenstår å sette opp, og på **Varslingsmetoder** når ingenting vesentlig mangler.

| Side | Hva den brukes til | Les mer |
| --- | --- | --- |
| **Oppsettsjekkliste** | Leder deg gjennom alt nedenfor, og viser hva som gjenstår. | |
| **Varslingsmetoder** | E-postene, telefonnumrene, appene og webhookene OneUptime kan nå deg på. E-posten du logger inn med, legges til for deg. | |
| **Slik når man meg** | Hvilken metode som brukes, og etter hvor lang tid, når en vaktpolicy varsler deg. | [Eskaleringsregler](/docs/on-call/escalation-rules) |
| **Varslingsinnstillinger** | Hvilke oppdateringer om hendelser, varsler, monitorer og mer du får, og på hvilken kanal. | |
| **E-postinnstillinger** | Hvor mange e-poster du får: én om gangen, eller samlet. | [Varslingsoppsummering](/docs/emails/notification-rollup) |
| **Vaktlogger** | Hver tilkalling sendt til deg, og hva som skjedde med den. | |
| **Innkommende telefonnumre** | Nummeret en policy for innkommende anrop ringer deg på. | [Policy for innkommende anrop](/docs/on-call/incoming-call-policy) |
| **Kalenderfeed** | Vaktene dine i Google Calendar, Apple Calendar eller Outlook. | [Kalenderfeeder](/docs/on-call/calendar-feeds) |

## Språk og tema

Temaet ditt lagres i nettleseren din, så still det inn på nytt i en annen nettleser eller på en annen enhet. Språket ditt lagres på kontoen så snart du velger det, og alle nettlesere du logger inn i, starter på det. De beholdes når du logger ut, så på en delt datamaskin starter neste person med innstillingene dine.

- **Språk**: dashbordet starter på nettleserens språk. Bruk språkmenyen nederst på hver side for å bytte. Valget ditt lagres på kontoen, som **Språk** på profilen din, og OneUptime skriver vakttilkallingene dine på det. Se [Språket i tilkallingene dine](/docs/notifications/index#språket-i-tilkallingene-dine). Denne dokumentasjonen har sin egen språkmeny øverst.
- **Tema**: velg **Lyst**, **Mørkt** eller **System** i brukermenyen. **System** er lyst eller mørkt etter hvordan enheten din er stilt inn, og skifter med den; alle nettlesere starter med det. Påloggingssidene bruker samme tema.

## Slett kontoen din

Åpne **Faresone → Slett konto**. Du kan bare slette kontoen når du ikke er med i noe prosjekt: siden viser prosjektene du fortsatt er med i. Forlat dem først, klikk så på **Slett konto**, og bekreft. Sletting av kontoen er permanent og kan ikke angres. Før OneUptime sletter kontoen din, ber den deg bekrefte at det er deg.

## Feilsøking

:::details Jeg fikk ikke e-posten for å bekrefte adressen min
Logger du inn på nytt, sendes en ny lenke: sjekk også søppelpostmappen. Kan du ikke logge inn, bruk **Glemt passord?** på innloggingssiden. Tilbakestillingslenken bekrefter også adressen din.
:::

:::details Registreringen sendte meg en e-post om at jeg allerede har en konto
Den adressen har allerede en OneUptime-konto, så registreringen opprettet og endret ingenting. Logg inn med den, eller bruk **Glemt passord?** på innloggingssiden hvis du ikke husker passordet ditt. Registreringssiden sier det samme for alle adresser, så den forteller ingen hvilke adresser som har en konto.
:::

:::details E-postadressen min har ikke endret seg
Adressen din endres først når du åpner lenken OneUptime sendte til den nye adressen, og bare i en nettleser der du er logget inn på kontoen din. Lenken virker i 24 timer: Har den utløpt, står det på profilen din, og **Send lenken på nytt** sender en ny. Bruker en annen konto allerede den adressen, står det i e-posten som ble sendt dit, og adressen din forblir som den er.
:::

:::details Jeg fikk en e-post om at e-postadressen min er endret
OneUptime sender en e-post til adressen kontoen din hadde hver gang adressen endres: når du åpner lenken som ble sendt til en ny adresse, når en serveradministrator endrer den, eller når identitetsleverandøren til organisasjonen din endrer den. Endret du den selv, trenger du ikke gjøre noe. Hvis ikke, har noen som kunne logge inn på kontoen din, flyttet den til en egen adresse: Kontakt serveradministratoren din fra den gamle adressen din, eller support@oneuptime.com på OneUptime Cloud, som kan flytte den tilbake. E-posten viser bare en del av den nye adressen og har ingen lenke for å angre endringen: En slik lenke ville virket for alle som leser den gamle innboksen din.
:::

:::details Jeg fikk en e-post om en ny pålogging
Når noen logger inn med passordet ditt alene, fra en enhet eller et land kontoen din ikke har vært brukt fra i det siste, skriver OneUptime til deg når det var, hvorfra og på hvilken enhet. Var det deg selv, på en ny telefon eller på reise, trenger du ikke gjøre noe. Hvis ikke, kjenner noen andre passordet ditt: Tilbakestill det med knappen i e-posten, som logger alle enheter av kontoen din. Åpne deretter **Sikkerhet → Tofaktorautentisering**, og legg til et andre steg, så passordet ditt alene ikke lenger åpner kontoen din. En innlogging som krevde mer enn passordet ditt, for eksempel et andre steg, en passnøkkel, en lenke på e-post eller enkel pålogging, sender ingen slik e-post.
:::

:::details Jeg har mistet autentiseringsappen min
Ved det andre steget av innloggingen velger du **Mistet tilgangen til autentiseringsappen din?** og skriver inn en av reservekodene dine. Åpne deretter **Sikkerhet → Tofaktorautentisering**, og legg til den nye appen. Uten reservekoder ber du en administrator av OneUptime-installasjonen din om å tilbakestille tofaktorautentiseringen på kontoen din. Er du den eneste, se [Slipp en hovedadministrator inn igjen](/docs/self-hosted/hardening#slipp-en-hovedadministrator-inn-igjen). På OneUptime Cloud skriver du i stedet til support@oneuptime.com, eller du ber, hvis SSO styrer påloggingen din, en Prosjekteier om å fjerne påloggingsinnstillingene dine.
:::

:::details Innloggingen ber meg vente før jeg prøver en ny kode
Etter fem feil koder på rad venter hver neste kode før den blir sjekket: ett minutt, så to, så fire og så videre, opptil en time. OneUptime teller feil koder for kontoen din uansett hvor de skrives inn, sender deg en e-post når ventetidene begynner, og begynner å telle på nytt når du skriver inn en riktig kode. Vent og prøv igjen, logg inn med en sikkerhetsnøkkel, eller velg **Mistet tilgangen til autentiseringsappen din?** og skriv inn en reservekode. Hvis det ikke var du som skrev inn de kodene, kjenner noen passordet ditt, kan lese e-posten din eller har på OneUptime Cloud logget inn som deg med enkel pålogging i et prosjekt, og e-posten OneUptime har sendt deg, sier hvilket av dem. Hvis de kan lese e-posten din, må du først endre passordet til e-postkontoen din og fjerne all videresending du ikke har satt opp selv: et nytt OneUptime-passord alene hindrer dem ikke i å be om en ny innloggingslenke. Tilbakestill deretter passordet ditt med **Glemt passord?** på innloggingssiden, som avslutter ventetiden og gjør enhver innloggingslenke som allerede er sendt, ugyldig. På OneUptime Cloud kan ingen prosjekter deretter logge deg inn med enkel pålogging før du bekrefter den på nytt fra e-posten din: kom de den veien, si det også til en administrator i prosjektet.
:::

:::details Tidene i dashbordet er en time feil
Dashbordet viser tider i **Tidssone** fra profilen din, ikke i datamaskinens. Sjekk den under **Brukerprofil → Oversikt**.
:::

## Neste steg

:::cards
- [Startside og snarveier](/docs/introduction/home): Finn frem i dashbordet.
- [Eskaleringsregler](/docs/on-call/escalation-rules): Hvordan en vaktpolicy varsler deg.
- [Brukere, team og tillatelser](/docs/permissions/index): Hva som avgjør hva du kan gjøre i et prosjekt.
- [SSO](/docs/identity/sso): Logg inn gjennom identitetsleverandøren til bedriften din.
:::
