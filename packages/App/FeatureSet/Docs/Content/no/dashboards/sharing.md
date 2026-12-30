# Deling & offentlige dashbord

Som standard er et dashbord privat for prosjektet ditt: bare personer som logger på prosjektet ditt, kan se det. Du kan også dele det via en offentlig lenke, beskytte lenken med et passord eller be de besøkende om å logge på, begrense den til bestemte IP-adresser og hoste dashbordet på ditt eget domene. Denne siden dekker alt dette.

:::cards
- [Hvem som kan se et dashbord](#hvem-som-kan-se-et-dashbord): Ett valg av fire, med abonnementet hvert valg krever.
- [Deling med passord](#deling-med-passord): Del lenken, og deretter passordet, med personene som skal se det.
- [Bare personer som logger inn](#bare-personer-som-logger-inn): Inviter personene som kan åpne det, eller la den enkle påloggingen deres logge dem på.
- [IP-tillatelsesliste](#ip-tillatelsesliste): Åpne den offentlige lenken bare for kontoret ditt eller VPN-en din.
- [Egendefinerte domener](#egendefinerte-domener): Server dashbordet på ditt eget domene, med et gratis sertifikat.
:::

## Hva en besøkende går gjennom

En besøkende som åpner den offentlige lenken til et dashbord, møter hver av disse kontrollene etter tur. Prosjektmedlemmer som logger på OneUptime, ser dashbordet inne i produktet, uansett hva du velger her.

```mermaid title="Hva en besøkende ser når de åpner den offentlige lenken"
flowchart TB
    visit["En besøkende åpner<br/>den offentlige lenken"] --> shared("Er dashbordet<br/>delt offentlig?")
    shared -->|"Nei"| missing["En side med<br/>'ikke funnet'"]
    shared -->|"Ja"| allowed("Står adressen deres<br/>på IP-tillatelseslisten?")
    allowed -->|"Ja, eller<br/>ingen liste"| signin("Må besøkende<br/>logge på?")
    allowed -->|"Nei"| denied["En side med<br/>Access Denied"]
    signin -->|"Ja"| signinpage["Påloggings-<br/>siden"]
    signinpage --> board["Dashbordet"]
    signin -->|"Nei"| locked("Kreves det<br/>et passord?")
    locked -->|"Ja"| prompt["Spørsmålet<br/>om passordet"]
    prompt --> board
    locked -->|"Nei"| board
```

## Hvem som kan se et dashbord

Åpne dashbordet, og velg **⋯ → Del**, eller åpne **Deling** i dashbordets sidemeny. Kortet **Hvem som kan se dette dashbordet** er ett valg:

- **Bare personer i dette prosjektet** (standard): medlemmer ser dashbordet når de logger på OneUptime. Det har ingen offentlig lenke: den offentlige adressen viser den samme siden med "ikke funnet" som en adresse uten dashbord, og ingenting om dashbordet, ikke engang navnet.
- **Alle med lenken**: dashbordet er offentlig. Alle som har lenken, kan se det uten å logge på.
- **Alle med lenken og et passord**: besøkende åpner lenken og skriver deretter inn ett passord som du deler med dem. Ingen trenger en konto.
- **Bare personer som logger inn**: dashbordet har en offentlig lenke, og bare personene du velger, åpner det når de har logget på der: de private brukerne du inviterer, og personene den enkle påloggingen deres slipper inn. Se [Bare personer som logger inn](#bare-personer-som-logger-inn).

Når du velger et alternativ, blir du bedt om å bekrefte, med en forklaring av hva som endres for besøkende, og så gjelder det umiddelbart. Velger du **Alle med lenken og et passord**, ber den samme dialogen om passordet når dashbordet ikke har noe; så lenge det er valget, erstatter **Endre passord** det. Så lenge dashbordet er offentlig, står adressene besøkende åpner det på, under valget: først de egendefinerte domenene, deretter den offentlige lenken, hver med **Kopier lenke**. Et egendefinert domene som ikke er live ennå, er merket med **Ikke live ennå**, med årsaken. Så lenge **Bare personer som logger inn** er valget, er **Private brukere** og **Enkel pålogging** ett klikk unna under det.

Innenfor prosjektet styrer eiere og etiketter hvem som ser hva: se [Dashbord-konfigurasjon & tillatelser](/docs/dashboards/configuration). Den som kan se dashbordet, men ikke redigere det, ser valget og kan kopiere den offentlige lenken, men kan ikke endre valget.

På OneUptime Cloud krever deling av et dashbord abonnementet **Growth**: på et lavere abonnement viser de offentlige valgene abonnementet de krever, og kan ikke velges. Å gjøre et dashbord privat igjen (**Bare personer i dette prosjektet**) fungerer på alle abonnementer, så et dashbord som sto offentlig da en prøveperiode tok slutt, eller etter et bytte til et lavere abonnement, alltid kan slutte å være delt; dialogen sier at det krever **Growth** å dele det igjen. Å bytte mellom **Alle med lenken** og **Alle med lenken og et passord**, og å endre passordet, fungerer på alle abonnementer. **Bare personer som logger inn** krever også **Growth**, slik de private brukerne gjør, og den enkle påloggingen krever **Scale**; å bytte bort fra det fungerer på alle abonnementer, og dialogen sier at det krever **Growth** å velge det igjen. Et dashbord som opprettes gjennom API-et eller Terraform, er underlagt de samme abonnementene: opprettet offentlig krever det **Growth**, og opprettet med en IP-tillatelsesliste **Scale**.

Valget lagres i fire kolonner, som API-et og Terraform leser og skriver: `isPublicDashboard`, `enableMasterPassword`, `masterPassword` og `requireSignIn`. Bare et offentlig dashbord har en offentlig lenke, og de besøkende blir bedt om passordet når `enableMasterPassword` er på. Et offentlig dashbord med `enableMasterPassword` på, men uten angitt passord, slipper ingen inn via den offentlige lenken: siden **Deling** viser det som **Alle med lenken og et passord**, sier at ingen kan åpne lenken ennå, og tilbyr **Angi passord**. Å velge **Bare personer i dette prosjektet** slår også av `enableMasterPassword` og beholder passordet, slik at en ny deling med passord kan bruke det igjen. Et offentlig dashbord med `requireSignIn` på ber de besøkende om å logge på, og aldri om passordet: å velge **Bare personer som logger inn** slår av `enableMasterPassword` og beholder også passordet.

## Offentlige dashbord

Et offentlig dashbord:

- Åpnes alltid for lesing. Besøkende kan ikke redigere det og ser aldri redigeringskontrollene.
- Inneholder variablene du har lagt til. Besøkende velger i de samme velgerne som teamet ditt bruker, og kan endre tidsintervallet, zoome, slå på automatisk oppdatering og gå til fullskjerm. Det åpnes med dashbordets standardtidsrom og automatiske standardoppdatering, og nettleseren til hver besøkende husker deres egne valg.
- Lar besøkende [sortere listene og tabellene](/docs/dashboards/widgets#sortere-lister-og-tabeller) ved å klikke på en kolonneoverskrift, slik teamet ditt gjør. Nettleseren til hver besøkende husker deres egen sortering, og OneUptime sorterer selv hele listen, alltid bare etter en av widgetens egne kolonner.
- Bruker merkevaren du angir på dashbordets side **Merkevare**: sidetittel, beskrivelse, logo, tema, favicon.
- Lar hver besøkende bytte mellom det lyse og det mørke dashbordet med en sol- eller måneknapp i verktøylinjen; [Tema](#tema) forklarer hvordan.
- Snakker språket til hver besøkende: nettleserens, eller det de velger med globusknappen i verktøylinjen, og som nettleseren deres husker. Fra 19.1.0 snakker widgetene det også, med datoer og tall. Det du selv har skrevet, som titler, tekster og dine egne enheter, vises slik du skrev det.

Behandle deling av et dashbord som publisering av en nettside. Alle widgets på det blir lesbare for alle med lenken. Se hva som er på lerretet før du deler det.

Hver widget publiserer bare det den tegner, og bare for ressursene den er rettet mot. En SLO-widget publiserer for eksempel nøkkeltallene til det SLO-et, men aldri definisjonen: se [SLO](/docs/dashboards/widgets#slo). Widgets med en **Datakilde** publiserer dataene sine, aldri spørringene sine: en widget på **Målingene i dette prosjektet (PromQL)** tegner det spørringene som er lagret i den returnerer, kjørt over alle tjenestene i prosjektet, og en widget med en ekstern datakilde fjernes helt fra et offentlig dashbord i stedet for å gjengis. Noen få andre widgets kan ikke vises uten en pålogget økt, og sier det på sin plass: [På et offentlig dashbord](/docs/dashboards/widgets#på-et-offentlig-dashbord) viser hvilke. De publiserer bare tittelen sin, aldri søkene og filtrene de leser dataene sine med. Også variabler publiserer bare det velgerne deres viser: spørringen til en eldre spørringsvariabel publiseres aldri.

## Deling med passord

Velg **Alle med lenken og et passord**, og skriv inn passordet i dialogen. Besøkende ser et spørsmål om passordet før dashbordet vises. Spørsmålet viser dashbordets navn, sidetittel og favicon, i dashbordets tema, og ingenting annet: beskrivelsen, logoen og widgetene vises når passordet er skrevet inn. Passordet lagres som en hash: ingen kan lese det tilbake. Et nytt passord fungerer umiddelbart; de som skrev inn det gamle, kan fortsette å se dashbordet i opptil 7 dager.

Bruk et passord når:

- Du vil dele med en partner eller kunde, men ikke vil at URL-en skal være nyttig hvis den lekker.
- Dashbordet er "halvoffentlig": åpent nok til at du ikke vil invitere hver seer som teammedlem, men ikke åpent nok til å legge det på det åpne internettet.

For strengere tilgangskontroll (separate kontoer per seer, et revisjonsspor over hvem som så hva) holder du dashbordet på **Bare personer i dette prosjektet** og inviterer heller seerne som skrivebeskyttede teammedlemmer, eller velger **Bare personer som logger inn**.

## Bare personer som logger inn

Velg **Bare personer som logger inn** for å la bare personene du velger, åpne den offentlige lenken. Hver besøkende møter først en påloggingsside, på den offentlige lenken og på hvert egendefinerte domene. Den viser dashbordets navn, sidetittel og favicon, i temaet dets, og ingenting annet: verken widgetene eller hvem som kan logge på. Etter påloggingen viser dashbordet hvem som er logget på, med en knapp for å logge ut.

Åpne **Offentlig lenke → Private brukere** i dashbordets sidemeny for å legge til personene som kan logge på, via e-post. Hver får en invitasjon på e-post med en lenke der de velger et passord. Lenken virker i 24 timer, og påloggingssidens lenke for glemt passord sender en ny. Tabellen viser hvem som er **Registrert**, hvem sin invitasjon er **Invitasjon sendt**, og når hver enkelt var **Sist innlogget**. Å fjerne noen, eller et nytt passord, logger dem ut overalt ved neste forespørsel.

Åpne **Offentlig lenke → Enkel pålogging** for å la identitetsleverandøren deres logge personer på, med SAML eller OpenID Connect. Hver leverandør viser verdiene du limer inn i identitetsleverandøren. Alle identitetsleverandøren slipper inn, blir en privat bruker første gang de logger på. Å slå av en leverandør, eller slette den, logger ut alle den har logget på. **Krev SSO for å logge på** slår av pålogging med passord: alle logger da på med enkel pålogging, og alle som er logget på med et passord, logges ut ved neste forespørsel.

En pålogging varer til den har vært ubrukt i 30 dager. Informasjonskapslene sendes bare til dashbordets egen adresse, så ingen andre nettsteder kan lese dashbordet med dem eller logge noen ut. Påloggingsforsøk er begrenset for hver adresse og hver konto, og påloggingssiden og siden for glemt passord svarer likt, enten en adresse kan logge på eller ikke.

Gjennom API-et er private brukere og leverandører av enkel pålogging egne oppføringer: `/dashboard-private-user`, `/dashboard-sso` og `/dashboard-oidc`, hver med tillatelser oppkalt etter seg.

## IP-tillatelsesliste

Under **Flere innstillinger** på siden **Deling** begrenser seksjonen **IP-tillatelsesliste** (kolonnen `ipWhitelist`) den offentlige lenken til IP-adressene eller IPv4-områdene du lister opp, én per linje, for eksempel `203.0.113.7` eller `10.0.0.0/8`. Den gjelder med eller uten passordet; prosjektmedlemmer som logger på, påvirkes ikke. La den stå tom for å tillate alle adresser. Den lagres for seg, atskilt fra valget, og å endre den krever abonnementet **Scale** på OneUptime Cloud; å tømme den fungerer på alle abonnementer. Så lenge en liste gjelder, viser den sammenslåtte overskriften for **Flere innstillinger** **IP-tillatelsesliste** med antall oppføringer den har. Selvhostet er det en del av Enterprise Edition å endre den: på Community Edition gjelder en liste som allerede er angitt, fortsatt og kan bare fjernes.

Bruk den når:

- Dashbordet bare skal kunne nås fra kontoret ditt eller VPN-en din.
- En leverandørportal bare skal kunne nås fra leverandørens kjente IP-er.
- Du vil ha ekstra beskyttelse i tillegg til et passord.

Forespørsler fra en hvilken som helst annen IP avvises med en side med **Access Denied** som ikke viser noe om dashbordet: verken navnet, merkevaren eller spørsmålet om passordet. En linje som verken er en IP-adresse eller et IPv4-område, avvises når du lagrer, fordi serveren ville hoppet over den.

## Egendefinerte domener

Som standard serveres et offentlig dashbord på den offentlige lenken, på OneUptimes egen adresse. For å hoste det på ditt eget underdomene, som `dashboard.acme.com`, åpner du **Offentlig lenke → Egendefinerte domener** i dashbordets sidemeny. Det fungerer nøyaktig som siden **Egendefinerte domener** for en statusside.

Kortet heter **Egendefinerte domener** og sier hva du skal gjøre: pek hvert domenes CNAME-post mot installasjonens CNAME-post for dashbord, så utsteder OneUptime domenets SSL-sertifikat og fornyer det for deg. Tabellen har to kolonner, **Domene** og **Status**.

Å legge dashbordet på ditt eget domene tar tre steg, og bare de to første er dine:

1. **Legg til domenet**: skriv inn adressen folk skal åpne, som `dashboard.acme.com`.
2. **Legg til DNS-postene** hos DNS-leverandøren din. Dialogen **DNS-oppsett** viser dem: en CNAME-post for adressen og, første gang prosjektet bruker et domene, en TXT-post som viser at prosjektet eier det.
3. **Det gratis SSL-sertifikatet utstedes automatisk** så snart posten er funnet. Det er ingen knapp å trykke på.

Når det er bekreftet, kan dashbordet nås både på det egendefinerte domenet ditt og på den opprinnelige URL-en.

### Legg til domenet

Klikk på **Legg til egendefinert domene**. Dialogen ber om én ting:

- **Domene**: hele adressen folk skal åpne, med plassholderen `dashboard.example.com`. En innlimt lenke fungerer også: bare vertsnavnet beholdes. For å bruke roten av et domene skriver du selve domenet.
- **Flere felt**: sammenslått. Så lenge det er sammenslått, sier overskriften hvilket sertifikat domenet skal bruke: "Vi utsteder et gratis SSL-sertifikat for dette domenet og fornyer det automatisk." Åpne det bare for å bruke ditt eget sertifikat (se nedenfor).

Klikk på **Fortsett**. Hvis prosjektet har bekreftet domenet adressen ligger på, under **Prosjektinnstillinger → Avansert → Domener**, legges domenet til, og **DNS-oppsett** for det åpnes. Hvis ikke, legger OneUptime til det domenet i prosjektet, og **DNS-oppsett** åpnes også med TXT-posten, så du bekrefter det der og da. Et domenes fulle navn ligger fast når du legger det til, så **Rediger** endrer bare sertifikatet. For å bruke en annen adresse legger du til den og sletter den gamle.

### DNS-oppsett og Sjekk nå

Dialogen **DNS-oppsett** viser hver post du skal legge til hos DNS-leverandøren din, ett felt per rad, hvert med en kopieringsknapp: **Type** `CNAME`, **Navn** det fulle domenet du la til, og **Verdi** installasjonens CNAME-post for dashbord, etter domenets TXT-post så lenge prosjektet ikke har bekreftet det. For et rotdomene, uten underdomene, legger dialogen til en merknad: mange DNS-leverandører tillater ikke en CNAME-post der, så bruk i stedet leverandørens ALIAS-, ANAME- eller CNAME-flattening-post med samme verdi.

OneUptime sjekker hvert ubekreftede domene, og når sjekken finner posten, bestiller det domenets gratis Let's Encrypt-sertifikat i samme sjekk, enten du kommer tilbake eller ikke. Det sjekker hvert 15. minutt den første timen etter at domenet er lagt til, hver time det første døgnet, daglig de første 30 dagene og ukentlig etter det. Redigerer du domenet, eller finner **Sjekk nå** ingen post, begynner dette på nytt. For å sjekke med en gang klikker du på **Sjekk nå**:

- **Posten er ikke funnet ennå.** Dialogen forblir åpen og sier under hver post hva OneUptime slo opp og hva som kom tilbake: ingenting, en annen verdi eller en adresse der det var ventet en CNAME-post. En ny DNS-post kan bruke litt tid på å dukke opp. Klikk på **Sjekk nå** igjen senere, eller overlat det til de planlagte sjekkene.
- **Posten er funnet.** Dialogen sier "CNAME-posten din er verifisert." og hva som skjer med sertifikatet videre. Det gratis sertifikatet bestilles i det øyeblikket, og er vanligvis aktivt innen 15 minutter.

Til et domene er bekreftet og sertifikatet er på plass, har raden en handling **DNS-oppsett** som åpner den samme dialogen. På et bekreftet domene der sertifikatbestillingen fortsetter å feile, eller der sertifikatet har utløpt, bestiller **Sjekk nå** der på nytt og viser hvorfor den siste bestillingen feilet. Den bestiller høyst én gang per domene hvert 15. minutt; innimellom fortsetter OneUptime å prøve på egen hånd, og venter litt lenger etter hver feil på rad. Fornyelse skjer automatisk, i god tid før sertifikatet utløper, og en mislykket DNS-sjekk fjerner aldri et sertifikat som fortsatt er gyldig.

### Slik leser du kolonnen Status

Kolonnen **Status** forteller hvor hvert domene er på veien mot HTTPS, i én av ti tilstander, de samme som for statussider. Når en bestilling har feilet, står årsaken på linjen under. Før et domene slutter å åpnes over HTTPS av en årsak bare prosjektet ditt kan rette, får Prosjekteierne en e-post om det, slik de gjør for en statussides domener.

| Hva kolonnen Status sier | Hva det betyr |
| --- | --- |
| Venter på DNS: legg til CNAME-posten. | CNAME-posten er ikke funnet ennå. Åpne **DNS-oppsett** for posten, legg den til hos DNS-leverandøren din, og klikk deretter på **Sjekk nå** eller vent på den neste planlagte sjekken. |
| Utsteder et gratis sertifikat, vanligvis innen 15 minutter. | Posten er bekreftet, og sertifikatet bestilles eller skrives ut. Ingenting å gjøre. |
| Kunne ikke utstede et gratis sertifikat ennå. Vi fortsetter å prøve. | Posten er bekreftet, men bestillingen av sertifikatet feilet, av årsaken på linjen under. Rett årsaken, åpne deretter **DNS-oppsett**, og klikk på **Sjekk nå** for å bestille på nytt med en gang. |
| Sertifikatet er utløpt. Vi fortsetter å prøve å fornye det. | Domenets sertifikat har utløpt fordi fornyelsene feilet. Åpne **DNS-oppsett**, og klikk på **Sjekk nå** for å fornye det med en gang og se hvorfor. |
| Sertifikat utstedt, fornyes automatisk. | Ferdig. Domenet serverer sertifikatet over HTTPS, og OneUptime fornyer det. |
| Sertifikat utstedt, men fornyelsen mislyktes. Vi fortsetter å prøve. | Domenet serverer fortsatt et gyldig sertifikat, men den siste fornyelsen feilet, av årsaken på linjen under. OneUptime prøver igjen i god tid før sertifikatet utløper. |
| Bruker det opplastede sertifikatet ditt. | Posten er bekreftet, og domenet serveres med sertifikatet du lastet opp. |
| Det opplastede sertifikatet utløper snart. Last opp et fornyet. | Sertifikatet du lastet opp, utløper innen 30 dager, på datoen på linjen under. Rediger domenet, og lim inn det fornyede sertifikatet før da. Oppsettets helse for prosjektet sier det også. |
| Det opplastede sertifikatet er utløpt. Last opp et fornyet. | Sertifikatet du lastet opp, utløp på datoen på linjen under, så nettlesere avviser domenet. Rediger domenet, og lim inn det fornyede sertifikatet. |
| Bekreftet. Bruker HTTPS fra din egen proxy. | På en selvdriftet installasjon uten Let's Encrypt-kontonøkkel er posten verifisert og domenet i drift. HTTPS-en står din egen proxy for, med mindre du laster opp et sertifikat. |

Hvis en bestilling feiler, er de vanlige årsakene en CAA-post på domenet ditt som ikke tillater `letsencrypt.org`, og, på en selvdriftet installasjon, en server som Let's Encrypt ikke kan nå på port 80.

### Ditt eget sertifikat, og ny utstedelse

For å bruke ditt eget sertifikat i stedet åpner du **Flere felt** når du legger til domenet, slår på **Last opp tilpasset sertifikat** og limer inn **Sertifikat** og **Sertifikatets private nøkkel**. OneUptime serverer det innen 15 minutter i stedet for å bestille et Let's Encrypt-sertifikat, og det erstatter ethvert Let's Encrypt-sertifikat domenet hadde fra før. Å fornye et opplastet sertifikat er opp til deg: rediger domenet og lim inn det nye. Nøkkelen lagres kryptert og vises aldri igjen. På et domene som serverer ditt eget sertifikat, er **Sertifikatets private nøkkel** tom i dialogen **Rediger**: la den stå tom for å beholde den lagrede nøkkelen, som er alt et sertifikat fornyet med samme nøkkel trenger, eller lim inn en ny nøkkel. På et domene med det gratis sertifikatet ber **Last opp tilpasset sertifikat** om nøkkelen når du slår det på. Et sertifikat og en nøkkel som ikke hører sammen, avvises, med årsaken under feltet som er feil. Det samme gjelder et sertifikat som er utløpt eller ikke er gyldig ennå, og et sertifikat der navnene ikke dekker domenet: Et wildcard-sertifikat dekker navnene ett nivå under sitt eget. Hvis domenet hadde et gratis sertifikat fra før, fortsetter OneUptime å fornye det mens ditt er i bruk, så det går umiddelbart å bytte tilbake.

Når et gratis sertifikat er bestilt for et domene, viser raden **Reissue SSL**, som ber Let's Encrypt om et helt nytt sertifikat når du vil ha et før den automatiske fornyelsen. Hvert domene kan få et nytt sertifikat én gang hver 24. time.

På en selvdriftet installasjon slås egendefinerte domener for dashbord på med miljøvariabelen `DASHBOARD_CNAME_RECORD` (`dashboard.cnameRecord` i Helm-chartet), som er målet CNAME-postene dine peker mot. Uten den sier kortet og dialogen **DNS-oppsett** "Custom Domains not enabled for this OneUptime installation" i stedet for å vise en post, og OneUptime bekrefter ikke domener og bestiller ikke sertifikater for dashbord. Gratis sertifikater er på med `PROVISION_SSL=true` (`ssl.provision` i Helm-chartet), eller bak en egen proxy med `CUSTOM_DOMAIN_CERTIFICATES=letsencrypt` (`letsEncrypt.enabled: true`): OneUptime lager Let's Encrypt-kontonøkkelen sin og tar vare på den, med mindre du setter din egen i `LETS_ENCRYPT_ACCOUNT_KEY` (`letsEncrypt.accountKey`). En installasjon uten noen av disse bestiller ingen sertifikater: et dashborddomene er i drift så snart posten er bekreftet, og serveres med HTTPS fra din egen proxy eller et sertifikat du laster opp.

### Hvem som kan sjekke og utstede på nytt

**Sjekk nå**, bestilling av et domenes sertifikat og **Reissue SSL** endrer domenet, så de krever tillatelse til å redigere det: **Edit Dashboard Domain**, eller en rolle som inkluderer den (Prosjekteier, Prosjektadministrator, Prosjektmedlem, Innstillingsadministrator eller Innstillingsmedlem).

Den som bare kan lese domenet, for eksempel en Leser eller en Innstillingsleser, ser fortsatt kolonnen **Status** og posten som skal legges til, i **DNS-oppsett**. For dem er **Sjekk nå** og **Reissue SSL** låst, og sier hvilken tillatelse som trengs. OneUptime fortsetter uansett å sjekke hvert domene og bestille sertifikatet på egen hånd.

Det samme gjelder API-nøkler. En nøkkel som bare kan lese dashborddomener, kan ikke kalle `verify-cname`, `order-ssl` eller `reissue-ssl` på `/dashboard-domain`. Gi den **Read Dashboard Domain** og **Edit Dashboard Domain** hvis den trenger det.

Et domene hører til ett dashbord i prosjektet om gangen. Du kan knytte mer enn ett egendefinert domene til ett enkelt dashbord hvis du serverer det samme innholdet til flere målgrupper: et kundevendt dashbord med din egen merkevare, et partnerdashbord med begges merkevare eller en offentlig helseside med sin egen URL. Et navn som en statusside eller et skjema allerede bruker, i hvilket som helst prosjekt, avvises: ett domene viser én statusside, ett dashbord eller ett skjema.

## Merkevare

På dashbordets side **Merkevare** kan du konfigurere:

- **Sidetittel**: det som vises i nettleserfanen og øverst på siden.
- **Sidebeskrivelse**: beskrivelsen som brukes av søkemotorer og forhåndsvisninger i sosiale medier.
- **Logo**: et bilde som vises i toppen av det offentlige dashbordet.
- **Logo for mørkt tema**: en logo laget for en mørk bakgrunn, som vises i stedet for logoen overalt der det offentlige dashbordet er mørkt.
- **Tema**: lyst, mørkt eller slik hver besøkendes enhet er innstilt; se [Tema](#tema).
- **Favicon**: det lille ikonet i nettleserfanen.

Logoen, logoen for mørkt tema og faviconet er filer som er lastet opp i dashbordets eget prosjekt, og det sjekkes hver gang et av dem lagres: fra dashbordet, API-et, Terraform eller en arbeidsflyt. En fil som er lastet opp i et annet prosjekt, avvises med de ordene en fil som ikke lenger finnes, får: "The logo's file could not be found. Upload the logo again.", "The dark theme logo's file could not be found. Upload the dark theme logo again." eller "The favicon's file could not be found. Upload the favicon again." Det offentlige dashbordet viser bare bilder fra sitt eget prosjekt.

Sidetittelen og beskrivelsen står også øverst i dashbordets verktøylinje for teamet ditt, i stedet for navnet og beskrivelsen. Logoene, temaet og faviconet gjelder bare for det offentlige dashbordet.

Besøkende ser merkevaren først når de har lov til å se dashbordet. Før passordet er skrevet inn, viser et dashbord som er delt med passord, bare sidetittelen, faviconet og temaet, og søkemotorer og lenkeforhåndsvisninger ser sidetittelen, men ikke sidebeskrivelsen. Et dashbord med en IP-tillatelsesliste viser merkevaren bare til adressene på listen, og søkemotorer og lenkeforhåndsvisninger ser ingenting av den.

### Tema

Kortet **Tema**, rett under logoen, bestemmer hvordan det offentlige dashbordet ser ut for de besøkende. Velg ett av de tre valgene, så lagres det med en gang; det finnes ingen knapp **Rediger**.

| Valg | Hva de besøkende ser |
| ------ | ----------------- |
| **Lyst** | Det lyse dashbordet, uansett hvordan enheten deres er innstilt. Dashbord som ble laget før innstillingen fantes, er **Lyst**, så de ser ut som de alltid har gjort. |
| **Mørkt** | Det mørke dashbordet, uansett hvordan enheten deres er innstilt. |
| **Som hver besøkendes enhet** | Lyst eller mørkt, slik enheten deres er innstilt, og dashbordet skifter med enheten mens det er åpent. |

Uansett hva du velger, lar en sol- eller måneknapp i dashbordets verktøylinje hver besøkende bytte til det lyse eller det mørke dashbordet eller tilbake til temaet du har angitt, og nettleseren deres husker valget for hvert offentlige dashbord på den adressen. På det mørke dashbordet vises logoen for mørkt tema i stedet for logoen; uten en står logoen på en lys bakgrunn, så en logo som er laget for en hvit side, fortsatt synes godt.

Et dashbord som lages fra nå av, starter med **Som hver besøkendes enhet**. Gjennom API-et og Terraform heter feltet `theme`, med en av verdiene `Light`, `Dark` eller `System` (**Som hver besøkendes enhet**), skrevet nøyaktig slik; enhver annen verdi avvises. En Terraform-konfigurasjon som ikke angir noe `theme`, får `Light`, så en konfigurasjon som ble skrevet før innstillingen, planlegger aldri en endring på et dashbord den styrer.

Temaet ligger i dashbordets HTML, så dashbordet tegnes i det fra starten: et mørkt dashbord blinker ikke hvitt mens det lastes, og spørsmålet om passordet tegnes også i det. Alle widgeter følger det; en HTML-widgets egen kode kan style det mørke temaet, slik [HTML](/docs/dashboards/widgets#html) beskriver. Sidene **Access Denied** og "ikke funnet" viser ingenting av et dashbord, så de følger den besøkende: det egne valget deres, ellers enheten deres.

## Innbygging

Du kan bygge inn et offentlig dashbord på ditt eget nettsted med en iframe, på den offentlige lenken eller på et av de egendefinerte domenene:

```html title="embed.html"
<iframe
  src="https://dashboard.acme.com"
  width="100%"
  height="800"
  frameborder="0"
></iframe>
```

Hvis dashbordet er delt med et passord, ser besøkende spørsmålet om passordet inne i iframen.

For å gi et innebygd dashbord nettstedets utseende legger du til `?theme=light` eller `?theme=dark` i adressen, som i `https://dashboard.acme.com/?theme=dark`: dashbordet tegnes da i det temaet for alle som åpner den adressen, uansett dashbordets eget tema og den besøkendes valg, og verktøylinjen har ingen temaknapp. `?theme=system` følger hver besøkendes enhet. Temaet beholdes gjennom spørsmålet om passordet.

## Send en lenke

Den offentlige lenken åpner dashbordet på de lagrede standardverdiene. For å sende en lenke som åpnes på en bestemt verdi, legger du variabelen til i den som `?var-<name>=<value>`, slik adresselinjen gjør når en besøkende velger en verdi; flere verdier atskilles med komma. For å åpne det med et eget tidsintervall eller en egen automatisk oppdatering legger du til `range` og `refresh` på samme måte: `?range=1d&refresh=1m` åpnes på det siste døgnet og oppdateres hvert minutt, slik en veggskjerm kanskje trenger. `range` tar `5m`, `15m`, `30m`, `1h`, `2h`, `3h`, `1d`, `2d`, `7d`, `14d`, `1mo` eller `3mo`, og `refresh` tar `off`, `5s`, `10s`, `30s`, `1m`, `5m` eller `15m`. De går foran dashbordets standarder og de besøkendes egne valg, og besøkende kan fortsatt endre dem. For å åpne dashbordet i et tema legger du til `theme=light`, `theme=dark` eller `theme=system`, slik [Innbygging](#innbygging) beskriver. For å åpne det ved én widget legger du til `widget=` med ID-en til widgeten, `componentId` i dashbordets JSON: dashbordet ruller til den widgeten og rammer den inn et øyeblikk, via den offentlige lenken som i OneUptime. En widget dashbordet ikke lenger har, åpner det øverst og sier det. Lenkene OneUptime lager til en widget, som i en advarsel som nevner hva som leser en måling, har det allerede.

## Neste steg

:::cards
- [Dashbord-konfigurasjon & tillatelser](/docs/dashboards/configuration): Eiere, etiketter og hvem som kan endre delingen.
- [Dashbord-variabler & filtre](/docs/dashboards/variables): Velgerne besøkende bruker, og lenker som beholder et utvalg.
- [Dashbord-widgets](/docs/dashboards/widgets): Hva hver widget publiserer på et offentlig dashbord.
- [Statussider – Oversikt](/docs/status-pages/index): Fortell kundene om tjenesten din er oppe.
:::
