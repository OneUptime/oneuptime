# Deling og sikkerhet

Et skjema er åpent for alle som har lenken, og hver innsending kan tilkalle vaktteamet ditt eller sette et vedlikeholdsvindu i kalenderen din. Denne siden handler om skjemaets side **Del** — lenken, å slå av skjemaet, meldingen etter innsending og IP-tillatelseslisten — og hver annen sjekk en forespørsel passerer på veien. Den handler også om å vise skjemaet på ditt eget domene.

:::cards
- [Del lenken](#del-lenken): Kopier den, åpne den, og tilbakestill den når den sprer seg for langt.
- [En lenke for hver mal](#en-lenke-for-hver-mal): Ett bokmerke per tilfelle, ett skjema bak alle.
- [Bare personer som logger inn](#bare-personer-som-logger-inn): Inviter personene som kan åpne skjemaet, eller la identitetsleverandøren deres logge dem på med enkel pålogging.
- [Egendefinerte domener](#egendefinerte-domener): Vis skjemaet på ditt eget domene, med et gratis sertifikat.
- [Hva som beskytter et skjema](#hva-som-beskytter-et-skjema): Hver sjekk en forespørsel passerer, i rekkefølge.
- [Feilsøking](#feilsøking): Hva hver melding på skjemaets side betyr, og hva du skal gjøre.
:::

## Siden Del

| Kort | Hva det inneholder |
| --- | --- |
| **Status** | **Tar imot innsendinger** — om skjemaets lenke fungerer. |
| **Delingslenke** | Hver adresse skjemaet svarer på, hver med **Kopier lenke**, og **Tilbakestill lenke**. |
| **Hvem som kan åpne dette skjemaet** | **Bare personer som logger inn** — om bare personene du velger, kan åpne skjemaet, når de logger på. |
| **Etter innsending** | **Takkemelding** folk ser når de har sendt inn, under nummeret på det skjemaet opprettet. |
| **Flere innstillinger** | **IP-tillatelsesliste**, sammenfoldet til du åpner den. |

## Del lenken

Kortet **Delingslenke** viser hver adresse skjemaet svarer på: først skjemaets [egendefinerte domener](#egendefinerte-domener), deretter lenken på OneUptime, som `https://oneuptime.com/accounts/form/<share-key>`:

- Hver adresse åpner skjemaet i en ny fane, slik folk ser det, og **Kopier lenke** ved siden av kopierer den.
- Et egendefinert domene som ikke virker ennå, er merket med **Ikke live ennå**, med årsaken. Uten egendefinert domene tilbyr en linje under lenken **Legg til et egendefinert domene**.
- **Tilbakestill lenke** gir skjemaet en ny lenke etter at du har bekreftet. Den gamle lenken slutter å fungere med en gang og viser meldingen om at skjemaet ikke er tilgjengelig, så alle du delte den med, trenger den nye. Bruk den når en lenke har spredt seg lenger enn den burde. Skjemaets egendefinerte domener inneholder ingen nøkkel, og fortsetter å virke.

Alle med lenken kan åpne skjemaet og sende det inn, uten en OneUptime-konto og uten å logge på. Å være pålogget endrer ingenting: OneUptime vet bare hvem som sendte inn, ut fra navnet og e-posten som er skrevet inn i skjemaet. Så behandle lenken som et telefonnummer til vaktteamet ditt. Del den der de som skal bruke den, finner den — en intranettside, en runbook for kundestøtte, en festet chatmelding — og ikke på et offentlig nettsted, med mindre du vil ha innsendinger fra hvem som helst.

For å la bare personene du velger, åpne og sende inn skjemaet, slår du på **Bare personer som logger inn** — se [Bare personer som logger inn](#bare-personer-som-logger-inn).

Lenken har en egen tilfeldig nøkkel, ikke skjemaets ID. På en selvdriftet installasjon serveres den fra din egen OneUptime-vert, og fungerer bare på adressen `HTTP_PROTOCOL` og `HOST` konfigurerer: åpnet under et annet navn på serveren, eller på IP-adressen, avvises skjemaets forespørsler som om de kom fra et annet nettsted.

Lenker til de gamle hendelsesskjemaene, `/accounts/incident-form/<share-key>`, åpner det samme skjemaet på den nye adressen.

### En lenke for hver mal

Hver av skjemaets [maler](/docs/forms/building#maler) har sin egen lenke: skjemaets lenke med `?template=` og malens id, som `https://oneuptime.com/accounts/form/<share-key>?template=<template-id>`. **Kopier lenke** på skjemaets side **Maler** kopierer den. Den åpner skjemaet med den malen fylt ut, så et team kan lagre ett bokmerke per tilfelle mens du beholder ett skjema. Når innsenderen velger en annen mal, følger adressen i nettleseren med, så lenken som kopieres, er skjemaet slik det vises. På et [egendefinert domene](#egendefinerte-domener) er lenken til en mal domenet med samme `?template=`, som `https://report.acme.com/?template=<template-id>`, og **Tilbakestill lenke** lar den virke.

En mals lenke er skjemaets lenke: den fungerer så lenge skjemaet står på **Tar imot innsendinger**, og **Tilbakestill lenke** trekker den tilbake sammen med resten. En lenke som nevner en mal du har slettet, åpner skjemaet som om den ikke nevnte noen — med standardmalen, hvis det finnes en.

### Slå av et skjema

For å slutte å ta imot innsendinger uten å slette skjemaet slår du av **Tar imot innsendinger**. Lenken viser da "Dette skjemaet er ikke tilgjengelig. Det kan være slått av, eller lenken kan være utdatert.", og kortet **Delingslenke** minner deg på at skjemaet er slått av. Slå det på igjen, så fungerer den samme lenken igjen. Skjemaets egendefinerte domener viser den samme meldingen mens det er slått av. Forespørslene det allerede har tatt imot, er fortsatt åpne for [dem som følger dem](/docs/forms/follow-ups).

### Takkemeldingen

Etter en innsending sier siden "Takk — svaret ditt er sendt." og gir nummeret på det som ble opprettet, deretter **Takkemelding**, i Markdown. Bruk den til å si hva som skjer videre, og hvor man skal henvende seg når noe haster. Uten en viser siden bare standardmeldingen.

Et bilde i skjemaets beskrivelse eller takkemelding vises for alle som åpner lenken så lenge skjemaet står på **Tar imot innsendinger**. Slå av skjemaet, eller ta ut bildet, så er bildet privat igjen, med mindre noe annet alle ser, fortsatt inneholder det.

## Bare personer som logger inn

Slå på **Bare personer som logger inn** under **Hvem som kan åpne dette skjemaet** på skjemaets side **Del** for å la bare personene du velger, åpne og sende inn skjemaet. Når du slår det på, blir du bedt om å bekrefte. Fra da av møter hver besøkende først en påloggingsside, på skjemaets lenke og på hvert egendefinerte domene. Den viser skjemaets navn og ingenting annet: verken spørsmålene, malene eller logoen, eller hvem som kan logge på. Etter påloggingen viser skjemaet hvem som er logget på, med **Logg ut** ved siden av.

Åpne **Private brukere** i skjemaets sidemeny for å legge til personene som kan logge på, via e-post. Hver får en invitasjon på e-post med en lenke der de velger et passord. Lenken virker i 24 timer, og **Glemt passordet?** på påloggingssiden sender en ny. Tabellen viser hvem som er **Registrert**, hvem sin invitasjon er **Invitasjon sendt**, og når hver enkelt var **Sist innlogget**. Å fjerne noen, eller et nytt passord, logger dem ut overalt ved neste forespørsel.

Åpne **Enkel pålogging** for å la identitetsleverandøren deres logge personer på, med SAML eller OpenID Connect. Hver leverandør viser verdiene du limer inn i identitetsleverandøren. Alle identitetsleverandøren slipper inn, blir en privat bruker første gang de logger på. Å slå av en leverandør, eller slette den, logger ut alle den har logget på. **Krev SSO for å logge på** slår av pålogging med passord: alle logger da på med enkel pålogging, og alle som er logget på med et passord, logges ut ved neste forespørsel.

En pålogging varer til den har vært ubrukt i 30 dager. Informasjonskapslene sendes bare med skjemaets egne forespørsler, så ingen andre nettsteder kan åpne eller sende inn skjemaet med dem eller logge noen ut. Påloggingsforsøk er begrenset for hver adresse og hver konto, og påloggingssiden og siden for glemt passord svarer likt, enten en adresse kan logge på eller ikke.

En innsending nevner bare navnet og e-posten som er skrevet inn i skjemaet, som på alle andre skjemaer, ikke den private brukeren som sendte den. Et bilde i skjemaets beskrivelse eller takkemelding forblir offentlig på adressen sin, som ikke kan gjettes, så lenge skjemaet tar imot innsendinger, som på en statusside som ber besøkende logge på: slik laster de private brukernes nettlesere det.

På OneUptime Cloud krever enkel pålogging **Scale**-planen, og det gjør **Krev SSO for å logge på** også. Gjennom API-et er private brukere og leverandører av enkel pålogging egne oppføringer: `/form-private-user`, `/form-sso` og `/form-oidc`, hver med tillatelser oppkalt etter seg.

## Egendefinerte domener

Som standard vises et skjema på lenken sin, på OneUptimes egen adresse. For å vise det på et domene du eier selv, som `report.acme.com`, åpner du skjemaets side **Egendefinerte domener**, rett etter **Del** i sidemenyen. Den virker som en [statussides egendefinerte domener](/docs/status-pages/branding-and-domains#egendefinerte-domener).

Å legge skjemaet på ditt eget domene tar tre trinn, og bare de to første er dine:

1. **Legg til domenet**: skriv inn adressen folk skal åpne, som `report.acme.com`.
2. **Legg til DNS-postene** hos DNS-leverandøren din. Dialogen **DNS-oppsett** viser dem: en CNAME-post for adressen og, første gang prosjektet bruker et domene, en TXT-post som viser at prosjektet eier det.
3. **Det gratis SSL-sertifikatet utstedes automatisk** så snart posten er funnet. Det finnes ingen knapp å trykke på.

Når domenet er live, viser kortet **Delingslenke** det over skjemaets lenke. Begge åpner det samme skjemaet.

### Legge til et domene

Klikk på **Legg til egendefinert domene**. Dialogen ber om én ting:

- **Domene**: hele adressen folk skal åpne, med plassholderen `report.example.com`. En innlimt lenke fungerer også: bare vertsnavnet beholdes. For å bruke roten av et domene skriver du selve domenet.
- **Flere felt**: brettet sammen. Åpne det bare for å bruke ditt eget sertifikat: slå på **Last opp tilpasset sertifikat**, og lim inn **Sertifikat** og dets **Sertifikatets private nøkkel**. Nøkkelen lagres kryptert og vises aldri igjen. Et sertifikat og en nøkkel som ikke hører sammen, avvises, med årsaken under feltet som er feil. Det samme gjelder et sertifikat som er utløpt eller ikke er gyldig ennå, og et sertifikat der navnene ikke dekker domenet: Et wildcard-sertifikat dekker navnene ett nivå under sitt eget.

Klikk på **Fortsett**. Hvis prosjektet har verifisert domenet adressen ligger på, under **Prosjektinnstillinger** > **Avansert** > **Domener**, legges domenet til, og domenets **DNS-oppsett** åpner. Hvis ikke, legger OneUptime til det domenet i prosjektet, og **DNS-oppsett** åpner også med TXT-posten, så du verifiserer det der og da. Navnet på et domene og skjemaet det viser ligger fast når det er lagt til, så **Rediger** endrer bare sertifikatet: for å endre ett av dem legger du til det nye domenet og sletter det gamle. På et domene som serverer ditt eget sertifikat, er **Sertifikatets private nøkkel** tom i dialogen **Rediger**: la den stå tom for å beholde den lagrede nøkkelen, som er alt et sertifikat fornyet med samme nøkkel trenger, eller lim inn en ny nøkkel. På et domene med det gratis sertifikatet ber **Last opp tilpasset sertifikat** om nøkkelen når du slår det på.

Et domene viser én statusside, ett dashbord eller ett skjema, så et navn som en av dem allerede har, i hvilket som helst prosjekt, avvises: "report.acme.com is already in use: a domain can show only one status page, dashboard or form. Choose another subdomain, or remove report.acme.com where it is used first."

### DNS-oppsett og Sjekk nå

Dialogen **DNS-oppsett** viser hver post du skal legge til hos DNS-leverandøren din, hvert felt med en kopieringsknapp: **Type** `CNAME`, **Navn** hele domenet du la til, og **Verdi** CNAME-posten til installasjonen din, etter domenets TXT-post så lenge prosjektet ikke har verifisert det. Under hver post sier **Sjekk nå** hva OneUptime slo opp og hva som kom tilbake. For et roddomene tillater mange DNS-leverandører ikke en CNAME-post: bruk i stedet leverandørens ALIAS-, ANAME- eller CNAME-flattening-post med samme verdi.

OneUptime sjekker hvert uverifiserte domene, og når det finner posten, bestiller det domenets gratis Let's Encrypt-sertifikat i den samme sjekken. Det sjekker hvert 15. minutt den første timen etter at domenet er lagt til, hver time det første døgnet, daglig de første 30 dagene og ukentlig etter det. Redigerer du domenet, eller finner **Sjekk nå** ingen post, begynner dette på nytt. Klikk på **Sjekk nå** for å sjekke med en gang. Til et domene er live, har raden en handling **DNS-oppsett** som åpner den samme dialogen, der **Sjekk nå** også bestiller på nytt et sertifikat som feilet eller har utløpt, høyst én gang per domene hvert 15. minutt. Fornyelsen skjer automatisk, i god tid før sertifikatet utløper.

Kolonnen **Status** sier hvor langt hvert domene har kommet på veien mot HTTPS, i de samme ti tilstandene som en statussides domener: se [Slik leser du domenets kolonne Status](/docs/status-pages/branding-and-domains#slik-leser-du-domenets-kolonne-status). Når en bestilling feilet, står årsaken på linjen under: som regel en CAA-post på domenet ditt som ikke tillater `letsencrypt.org`, eller, på en selvdriftet installasjon, en server som Let's Encrypt ikke når på port 80. Før et domene slutter å åpnes over HTTPS av en årsak bare prosjektet ditt kan rette, får Prosjekteierne en e-post om det, slik de gjør for en statussides domener.

Når det er bestilt et gratis sertifikat for et domene, viser raden **Reissue SSL**, som ber Let's Encrypt om et helt nytt sertifikat før den automatiske fornyelsen, én gang hver 24. time per domene. Skjemaet er online med det nåværende sertifikatet imens. Et sertifikat du har lastet opp, fornyer du selv: rediger domenet og lim inn det nye.

### Hva domenet viser

Et domene viser skjemaet sitt i roten, som `https://report.acme.com`, og ikke noe annet fra OneUptime: ingen innloggingsside og ikke noe annet skjema. Enhver annen adresse på domenet åpner skjemaet i roten og beholder spørringen, så lenken til en mal virker der også. Siden er skjemaets egen: logoen eller ingen, aldri OneUptimes, navnet som tittel på fanen, i det lyse temaet og uten OneUptimes analyser. Captcha, filer og takkemeldingen virker der som på lenken, og hver sjekk i [Hva som beskytter et skjema](#hva-som-beskytter-et-skjema) gjelder, med domenet som skjemaets egen side.

- **Tilbakestill lenke** endrer bare skjemaets lenke på OneUptime: domenene inneholder ingen nøkkel, så de fortsetter å virke.
- Å slå av **Tar imot innsendinger** lukker skjemaet også på domenene, med meldingen om at det ikke er tilgjengelig.
- Å slette skjemaet sletter domenene, og **Dupliser skjema** kopierer ingen av dem. Et slettet domene slutter straks å vise skjemaet.

### På en selvdriftet installasjon

Skjemaer bruker statussidenes CNAME-post: `STATUS_PAGE_CNAME_RECORD` i `config.env`, eller `statusPage.cnameRecord` i Helm-chartet. For å gi skjemadomener et eget mål setter du `FORM_CNAME_RECORD`: i `config.env` for Docker Compose, eller med chartets felles `extraEnv` i Helm-chartet. Uten noen av dem sier siden **Egendefinerte domener** at egendefinerte domener ikke er slått på, i stedet for å vise en post, og OneUptime verifiserer ingen skjemadomener og bestiller ingen sertifikater for dem.

Serveren må svare på port 80, der Let's Encrypt sjekker hvert domene. Gratis sertifikater er på med `PROVISION_SSL=true` (`ssl.provision` i Helm-chartet), eller bak en egen proxy med `CUSTOM_DOMAIN_CERTIFICATES=letsencrypt` (`letsEncrypt.enabled: true`): OneUptime lager Let's Encrypt-kontonøkkelen sin og tar vare på den, med mindre du setter din egen i `LETS_ENCRYPT_ACCOUNT_KEY` (`letsEncrypt.accountKey` i Helm-chartet). En installasjon uten noen av disse bestiller ingen sertifikater: domenet til et skjema er live så snart posten er verifisert, og vises med HTTPS fra din egen proxy eller et sertifikat du laster opp. Med captcha slått på må en nettstedsnøkkel som lister vertsnavnene den virker på, også liste skjemaets domener.

### Hvem som kan administrere domener

Prosjekteiere og Prosjektadministratorer, og alle med **Edit Form**, kan legge til domenene til et skjema, sjekke dem, utstede sertifikatene deres på nytt og slette dem. Det kan også tillatelsene bare for et skjemas domener, som **Edit Form Domain**: [Skjemaer – oversikt](/docs/forms/index#tillatelser) lister dem. Alle som kan lese et skjema, ser domenene, **Status** deres og posten i **DNS-oppsett**; for dem er **Sjekk nå** og **Reissue SSL** låst og sier hvilken tillatelse som trengs. En API-nøkkel virker på samme måte på `/form-domain`: `verify-cname`, `order-ssl` og `reissue-ssl` krever **Edit Form Domain** eller **Edit Form**.

## Hva som beskytter et skjema

```mermaid title="Åpne et skjema og sende det inn"
sequenceDiagram
    participant V as Den besøkendes nettleser
    participant O as OneUptime
    V->>O: Åpne skjemaet, fra skjemaets egen side
    O-->>V: Spørsmål, maler og merkevare
    V->>O: Send inn svarene
    O->>O: Hver sjekk nedenfor, i rekkefølge
    O-->>V: Nummeret på det som ble opprettet
```

Hver forespørsel passerer disse sjekkene, i denne rekkefølgen:

1. Forespørselen må komme fra skjemaets egen side, ikke fra et annet nettsted — se [Forespørsler fra andre nettsteder](#forespørsler-fra-andre-nettsteder).
2. Den må være innenfor frekvensgrensene.
3. Skjemaet må finnes, stå på **Tar imot innsendinger** og høre til et prosjekt på en plan som omfatter skjemaer.
4. Den må komme fra en adresse på **IP-tillatelsesliste**, når skjemaet har en.
5. Den må komme fra en av skjemaets private brukere, logget på, når skjemaet er satt til **Bare personer som logger inn** — se [Bare personer som logger inn](#bare-personer-som-logger-inn).
6. En innsending må bestå captchaen, når instansen har captcha slått på.
7. Hvert svar må være innenfor størrelsesgrensene og passe til spørsmålet — se [Bygg et skjema](/docs/forms/building#størrelsesgrenser).
8. Det svarene og innstillingene danner, må kunne opprettes: en hendelse eller et varsel trenger en alvorlighetsgrad, en begivenhet en slutt etter starten.
9. En innsending må passe innenfor skjemaets timekvote — se [Frekvensgrenser](#frekvensgrenser).
10. Filene må passe innenfor skjemaets timekvote for filer, rett før de lagres.

Et skjemas logo og favikon er en del av skjemaet: de sendes inne i svaret som åpner det, i base64, først når det har bestått de fem første sjekkene, og aldri fra en egen adresse. Ingen kan hente dem uten skjemaet, og ingen fil kan hentes via id-en sin gjennom et skjema; selve filene forblir private. Et skjema viser bare bilder som er lastet opp i dets eget prosjekt: en fil fra et annet prosjekt avvises når skjemaet lagres, og sendes aldri til siden.

### IP-tillatelsesliste

For å begrense et skjema til dine egne nettverk:

:::steps
1. Åpne skjemaets side **Del**.
2. Åpne **Flere innstillinger**, og klikk på **Rediger IP-tillatelsesliste**.
3. Angi ett nettverk per linje, og lagre. Kortet viser dem deretter under **IP-tillatelsesliste**.
:::

Hver linje er en av disse:

| Oppføring | Eksempel | Merknad |
| --- | --- | --- |
| En IPv4-adresse | `203.0.113.7` | |
| En IPv6-adresse | `2001:db8::7` | Passer uansett hvordan den er skrevet, med store bokstaver eller med nullene skrevet ut. |
| Et IPv4- eller IPv6-område, i CIDR-notasjon | `10.0.0.0/8`, `2001:db8::/32` | `/0`-områder avvises — la listen stå tom for å tillate alle nettverk. |

En IPv4-adresse må skrives som en IPv4-adresse: skrevet på IPv6-måten, som `::ffff:203.0.113.7`, avvises den. Listen sjekkes hver gang den lagres — fra dashbordet, API-et, Terraform eller en arbeidsflyt —, og en linje som aldri kan passe, avvises med en melding som nevner den. La listen stå tom for å tillate alle nettverk. Så snart den har en oppføring, avvises en forespørsel der adressen ikke kan fastslås.

På OneUptime Cloud krever det **Scale**-planen å angi IP-tillatelseslisten — både når et skjema opprettes med en via API-et og når det redigeres —, slik som IP-tillatelseslisten for et [offentlig dashbord](/docs/dashboards/sharing). Å tømme den fungerer på alle planer. Selvhostet er det en del av Enterprise Edition å endre den: på Community Edition gjelder en liste som allerede er angitt, fortsatt og kan bare fjernes.

### Forespørsler fra andre nettsteder

En nettleser forteller en server hvilken side som sendte en forespørsel. Når et annet nettsteds side får en besøkendes nettleser til å åpne eller sende inn et skjema, avvises forespørselen med "This form can only be used from its own page." — før noen frekvensgrense teller den, og uansett lenken, så svaret sier ingenting om hvilke skjemaer som finnes.

En forespørsel avvises når headeren `Sec-Fetch-Site` er til stede og sier noe annet enn `same-origin` eller `none`, eller når headeren `Origin` er til stede og ikke er OneUptime-adressen din — `HTTP_PROTOCOL` og `HOST`, med porten når `HOST` har en. En innsending må også sendes som JSON (`application/json`); en som sendes som skjemafelt fra en nettside, eller som ren tekst, avvises med "The request must be a JSON object holding the form's answers in "data".". Å lese et skjema krever også headeren skjemaets side legger til i hver forespørsel den gjør, `X-OneUptime-Form: 1`: en side kan ikke få en nettleser til å legge til en header uten et skript, og et annet nettsteds skript som legger til en, avslører seg selv med sin `Origin`.

### Frekvensgrenser

Å åpne et skjema og å sende det inn begrenses per nettverksadresse, og innsending begrenses også per skjema:

- **Å åpne et skjema** — per skjema fra én adresse, og per adresse på tvers av alle skjemaer, med plass til at et helt kontor åpner lenken samtidig. Over en av dem viser siden "For mange forespørsler. Prøv igjen senere." Hvis frekvensbegrenseren ikke kan nås, åpnes skjemaer fortsatt.
- **Å sende inn, per adresse** — per skjema fra én adresse, og per adresse på tvers av alle skjemaer. Over en av dem ser innsenderen "For mange innsendinger fra nettverket ditt. Vent noen minutter, og prøv igjen." Alle bak én adresse — et kontornettverk, en VPN-gateway — deler disse grensene, og hver innsending teller, også en som deretter avvises for et feil svar.
- **Å sende inn, per skjema** — hvor mange poster ett skjema kan opprette i løpet av en time, fra alle adresser til sammen, så selv innsendinger fra mange adresser samtidig bare kan tilkalle deg et begrenset antall ganger i timen. Bare en innsending som har bestått alle andre sjekker, teller, rett før posten opprettes. Over den ser alle "Dette skjemaet mottar for mange innsendinger akkurat nå. Prøv igjen senere." til vinduet er over. **Tilbakestill lenke** starter den nye lenken med en ny kvote.
- **Filer, per skjema** — hvor mange megabyte filer ett skjema kan ta imot i løpet av en time, fra alle adresser til sammen. Bare filene fra en innsending som har bestått alle andre kontroller, telles, rett før de lagres. Over grensen avvises en innsending med filer med "Dette skjemaet mottar for mange filer akkurat nå. Prøv igjen senere." til tidsvinduet er over; en innsending uten filer går fortsatt gjennom.

Hver grense svarer `429` med en header `Retry-After`, i sekunder, og siden forteller innsenderen når det kan prøves igjen. Vinduene er faste, ikke glidende. Hver grense per adresse teller også adressene i ett IPv6-/64 sammen, med ti ganger tallet sitt. Hvis frekvensbegrenseren ikke kan nås, avvises innsendinger i stedet for å slippes gjennom uten å telles: API-et svarer `503`, og innsenderen ser "Innsendinger kan ikke tas imot akkurat nå. Prøv igjen om noen minutter."

På en selvdriftet installasjon endrer disse miljøvariablene i OneUptime-appen grensene:

| Variabel | Standard | Hva den angir |
| --- | --- | --- |
| `FORM_RATE_LIMIT_WINDOW_SECONDS` | `60` | Vinduet for å åpne skjemaer, i sekunder. |
| `FORM_RATE_LIMIT_PER_FORM_AND_IP_PER_WINDOW` | `120` | Hvor ofte én adresse kan åpne ett skjema per vindu. |
| `FORM_RATE_LIMIT_PER_IP_PER_WINDOW` | `600` | Hvor ofte én adresse kan åpne skjemaer per vindu, på tvers av alle skjemaer. |
| `FORM_SUBMIT_RATE_LIMIT_WINDOW_SECONDS` | `900` | Vinduet for innsendingsgrensene per adresse, i sekunder. |
| `FORM_SUBMIT_RATE_LIMIT_PER_FORM_AND_IP_PER_WINDOW` | `10` | Innsendinger til ett skjema fra én adresse per vindu. |
| `FORM_SUBMIT_RATE_LIMIT_PER_IP_PER_WINDOW` | `30` | Innsendinger fra én adresse per vindu, på tvers av alle skjemaer. |
| `FORM_SUBMIT_RATE_LIMIT_PER_FORM_WINDOW_SECONDS` | `3600` | Vinduet for grensen per skjema, i sekunder. |
| `FORM_SUBMIT_RATE_LIMIT_PER_FORM_PER_WINDOW` | `60` | Poster ett skjema kan opprette per vindu, fra alle adresser til sammen. |
| `FORM_SUBMIT_FILE_RATE_LIMIT_WINDOW_SECONDS` | `3600` | Tidsvinduet for filgrensen per skjema, i sekunder. |
| `FORM_SUBMIT_FILE_RATE_LIMIT_MEGABYTES_PER_FORM_PER_WINDOW` | `200` | Megabyte filer ett skjema kan ta imot per tidsvindu, fra alle adresser til sammen. |

Hver variabel leser også det gamle navnet sitt, med `INCIDENT_FORM_` foran i stedet for `FORM_` — som `INCIDENT_FORM_SUBMIT_RATE_LIMIT_PER_FORM_PER_WINDOW` —, så en installasjon som hadde justert hendelsesskjemaer, beholder grensene sine; det nye navnet vinner når begge er angitt. På Docker Compose setter du dem i `config.env` og kjører `npm start` på nytt. Helm-chartets verdier sender dem ikke videre: Legg dem selv til i miljøet til containeren `app`, med `app.extraEnv` eller den felles `extraEnv` for hele chartet. `TRUSTED_PROXY_HOPS` bestemmer hvilken adresse grensene per adresse teller.

### Captcha

Når OneUptime-instansen din har hCaptcha slått på, viser skjemaet en captcha, og en innsending som ikke har bestått den, avvises. Det finnes ingen innstilling per skjema. En selvdriftet installasjon slår på captcha med `CAPTCHA_ENABLED`, `CAPTCHA_SITE_KEY` og `CAPTCHA_SECRET_KEY` — de samme innstillingene som beskytter registrering. Uten den bærer frekvensgrensene og IP-tillatelseslisten belastningen.

### Skanning etter skadevare

En selvhostet installasjon kan la ClamAV skanne hver fil folk sender, etter skadevare, før den lagres: filene i et skjema, og filene folk laster opp når de er logget inn eller med en API-nøkkel. Sett `CLAMAV_HOST` (og `CLAMAV_PORT`, `3310` som standard) til en ClamAV-daemon. Med Docker Compose starter `COMPOSE_PROFILES=clamav` og `CLAMAV_HOST=clamav` i `config.env` ClamAV-en som følger med OneUptime; med Helm slår du på `clamav.enabled`. En fil ClamAV flagger, avvises med navnet på filen, og ingenting fra innsendingen lagres. Så lenge ClamAV ikke svarer, avvises hver fil med "Filer kan ikke sjekkes for virus akkurat nå, så de ble ikke tatt imot. Prøv igjen om noen minutter." (503), slik at ingen fil lagres uten å være sjekket. Uten `CLAMAV_HOST` skannes ikke filer, som før.

ClamAV-en som følger med OneUptime, henter signaturene sine fra `database.clamav.net` når den starter, og holder dem oppdatert: en tilkobling ut av nettverket ditt. På et nettverk uten internettilgang setter du `clamav.privateMirror` (`CLAMAV_PRIVATE_MIRROR` på Docker Compose) for å hente dem fra et internt CVD-speil (med `ssl.trustedCaBundle` eller `TRUSTED_CA_CERTIFICATES_FILE` for HTTPS-speil med intern CA), setter `clamav.disableFreshclam: true` (`CLAMAV_DISABLE_FRESHCLAM=true`) med forhåndslastede signaturer i `clamav.existingSignaturesPvc`, eller setter `CLAMAV_HOST` (`clamav.host` i Helm-chartet) til en egen ClamAV-daemon: se [Air-gapped installasjon](/docs/installation/air-gapped#det-som-fortsatt-når-ut).

## Feilsøking

:::details Lenken sier at skjemaet ikke er tilgjengelig
"Dette skjemaet er ikke tilgjengelig. Det kan være slått av, eller lenken kan være utdatert." Siden gir det samme svaret uansett årsak, så den aldri forteller en fremmed om et skjema finnes:

- **Tar imot innsendinger** er slått av på siden **Del**.
- Lenken ble erstattet med **Tilbakestill lenke**. Del den nye.
- Skjemaet ble slettet.
- På OneUptime Cloud er prosjektet under **Growth**-planen, eller abonnementet er ikke betalt.
- Lenken ble kuttet da den ble kopiert.
:::

:::details Skjemaets domene viser ikke skjemaet
Åpne skjemaets side **Egendefinerte domener**, og les domenets kolonne **Status**: til posten er verifisert og sertifikatet er på plass, viser en nettleser en sertifikatadvarsel eller ingenting i det hele tatt. Et domene som ikke lenger står på siden, fordi det selv eller skjemaet ble slettet, viser en side om at ingenting ble funnet, og et domene der det overordnede domenet ikke lenger er verifisert, viser meldingen om at skjemaet ikke er tilgjengelig. På en selvdriftet installasjon sjekker du at posten peker på OneUptime-serveren din, og at serveren svarer på port 80 og 443.
:::

:::details Skjemaet kan bare åpnes fra et tillatt nettverk
"Dette skjemaet kan bare åpnes fra et tillatt nettverk." Innsenderens adresse er ikke på skjemaets **IP-tillatelsesliste**: legg til nettverket, eller tøm listen. På en selvdriftet installasjon bak en proxy eller lastbalanserer sjekker du `TRUSTED_PROXY_HOPS` — når den er for lav, ser OneUptime proxyens adresse i stedet for innsenderens. Siden sier det samme når skjemaet ble åpnet på en annen adresse enn din egen OneUptime sin: åpne lenken nøyaktig slik kortet **Delingslenke** viser den.
:::

:::details For mange innsendinger
"For mange innsendinger fra nettverket ditt. Vent noen minutter, og prøv igjen." Alle bak én adresse deler grensene per adresse, noe som betyr noe under et stort utfall, når mange melder samtidig. Siden sier når det kan prøves igjen. "Dette skjemaet mottar for mange innsendinger akkurat nå. Prøv igjen senere." er i stedet kvoten per skjema: den handler ikke om innsenderens nettverk, og meldinger tas imot igjen når vinduet er over. Hvis innsendingene ikke er ekte fordi lenken har spredt seg lenger enn den burde, stopper **Tilbakestill lenke** den gamle lenken med en gang.
:::

:::details Innsendinger kan ikke tas imot akkurat nå
"Innsendinger kan ikke tas imot akkurat nå. Prøv igjen om noen minutter." Frekvensbegrenseren kunne ikke nås, så innsendinger avvises i stedet for å slippes gjennom uten å telles. Å åpne skjemaet fungerer fortsatt. På en selvdriftet installasjon sjekker du at Valkey, hurtigbufferen frekvensbegrenseren teller i, kjører og kan nås fra OneUptime-appen.
:::

:::details Dette skjemaet kan ikke opprette en hendelse fordi det ikke har noen alvorlighetsgrad
Skjemaet spør ikke om en alvorlighetsgrad, innstillingene nevner ingen — eller den de nevnte, ble slettet — og hendelsesmalen angir heller ingen. Velg en alvorlighetsgrad på skjemaets side **Ved innsending**. Se [Ingen alvorlighetsgrad, ingen hendelse](/docs/forms/on-submit#slik-blir-en-innsending-til-en-hendelse).
:::

:::details Dette skjemaet kan ikke opprette et varsel fordi det ikke har noen alvorlighetsgrad
Varselskjemaet spør ikke om en alvorlighetsgrad, og innstillingene nevner ingen — eller den de nevnte, ble slettet. Velg en alvorlighetsgrad på skjemaets side **Ved innsending**. Se [Slik blir en innsending til et varsel](/docs/forms/on-submit#slik-blir-en-innsending-til-et-varsel).
:::

:::details En innsending avvises
Meldingen sier hva som er galt: et påkrevd svar mangler eller er bare mellomrom, et svar er for langt eller passer ikke til spørsmålet, e-postadressen er ikke én vanlig adresse, eller et vedlikeholdsvindu slutter før det starter. "Captcha-verifiseringen mislyktes. Prøv igjen." betyr at captchaen ikke ble bestått, eller har utløpt: løs den igjen. På en selvdriftet installasjon der hver innsending feiler på captchaen, sjekker du at `CAPTCHA_SITE_KEY` og `CAPTCHA_SECRET_KEY` begge er angitt.
:::

:::details Et spørsmål er ikke på skjemaet
Byggeren markerer spørsmål den utelater fra det offentlige skjemaet — et egendefinert felt som ble slettet, for eksempel —, og **Forhåndsvisning** sier når den utelater ett. Se [Når byggeren markerer et spørsmål](/docs/forms/building#når-byggeren-markerer-et-spørsmål). Et spørsmål med merket **Skjult** utelates med vilje: bare maler svarer på det. Se [Skjulte spørsmål](/docs/forms/building#skjulte-spørsmål). Et spørsmål kan også være på skjemaet for én mal og ikke for en annen: hver mal kan skjule et spørsmål, eller stille et skjemaet skjuler. Åpne malens **Rediger**, og sjekk **Spørsmål**. Se [Slik spør en mal om hvert spørsmål](/docs/forms/building#slik-spør-en-mal-om-hvert-spørsmål).
:::

:::details En mal fyller ikke ut et spørsmål
En mals svar brukes bare så lenge det fortsatt passer til spørsmålet: et alternativ spørsmålet fortsatt tilbyr, en post skjemaet fortsatt tilbyr, tekst som ikke er for lang. Rediger malen, svar på spørsmålet igjen, og lagre den. Se [Maler](/docs/forms/building#maler).
:::

:::details Hendelsen eller begivenheten er ikke på statussiden
Det er med vilje: hendelser fra et skjema opprettes skjult, og vedlikeholdshendelser forblir skjult med mindre skjemaets innstillinger under **Publisering** sier noe annet. Se [Hva en innsending oppretter](/docs/forms/on-submit).
:::

:::details Ingen ble tilkalt
Et skjemas hendelse kjører vaktpolicyene innstillingene nevner, eller malens når de ikke nevner noen, og det vaktreglene dine legger til, som alle andre hendelser; et skjemas varsel kjører policyene innstillingene nevner, og det vaktreglene dine for varsler legger til. Uten noen av dem tilkalles ingen. Et varsel som starter i en senere tilstand, som **Bekreftet**, tilkaller med vilje ingen. Legg til en vaktpolicy på skjemaets side **Ved innsending**, eller skriv en vaktregel som matcher hendelsene eller varslene — på en etikett skjemaet alltid legger til, for eksempel.
:::

## Neste steg

:::cards
- [Skjemaer – oversikt](/docs/forms/index): Hva skjemaer er til, tillatelser og API-et.
- [Bygg et skjema](/docs/forms/building): Spørsmålene, skjulte spørsmål og maler.
- [Hva en innsending oppretter](/docs/forms/on-submit): Hendelsen eller begivenheten hver innsending oppretter.
- [Følge opp en innsending](/docs/forms/follow-ups): Den som sender, følger forespørselen sin, skriver til teamet ditt og legger til andre.
:::
