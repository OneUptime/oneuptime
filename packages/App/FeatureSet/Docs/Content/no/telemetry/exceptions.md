# Unntak

Unntakssporing samler feilene koden din kaster, og grupperer hver forekomst av den samme feilen i ett unntak, med stack trace, utvikling og forespørslene det skjedde i. Gå gjennom dem som en oppgaveliste: rett, løs eller arkiver støyen, og la AI åpne en pull request for dem den kan rette.

:::cards
- [Hvor unntak kommer fra](#hvor-unntak-kommer-fra): Spans og logger tjenestene dine allerede sender.
- [Gå gjennom listen](#gå-gjennom-listen): Det uløste først, støyen skjult.
- [Siden til et unntak](#siden-til-et-unntak): Stack trace, forekomster og kontekst.
- [Rett det med AI](#rett-det-med-ai): En pull request med rettingen, eller en regresjonstest.
- [Finn og rett nye og økende unntak med AI](#finn-og-rett-nye-og-økende-unntak-med-ai): Pull requests for unntakene OneUptime finner.
:::

## Hvor unntak kommer fra

Du sender ikke unntak for seg. OneUptime finner dem i telemetrien tjenestene dine allerede sender:

- en unntakshendelse på et span, som er det `recordException()` i OpenTelemetry skriver;
- en logg med attributtene `exception.type`, `exception.message` eller `exception.stacktrace`;
- en logg med alvorlighetsgraden Error eller Fatal der meldingen inneholder en stack trace, når loggen ikke ble skrevet inne i et span (spannet melder det allerede).

Hver forekomst grupperes med de tidligere forekomstene av samme feil i ett unntak:

```mermaid title="Slik kommer en forekomst inn i unntaket sitt"
flowchart TB
    span["Unntakshendelse<br/>på et span"] --> fp["Fingeravtrykk: tjeneste,<br/>type, melding, stakk"]
    log["Feillogg med<br/>en stack trace"] --> fp
    fp --> seen{"Sett før?"}
    seen -->|"Nei"| new["Nytt unntak,<br/>uløst"]
    seen -->|"Ja"| count["Telt igjen; gjenåpnet<br/>hvis det var løst"]
```

- **Ett unntak per tjeneste og feil.** Fingeravtrykket lages fra tjenesten, unntakstypen, meldingen og stack trace. Verdier som endrer seg fra kall til kall, tas ut først: UUID-er og andre ID-er, tidsstempler, IP- og e-postadresser, og tall med sju sifre eller flere. Derfor er `Order id=1042 not found` og `Order id=2077 not found` ett unntak. Et nytt unntak grupperes i stedet etter typen og funksjonene og filene i din egen kode i stack trace: linjenumre, bibliotekframes og meldingen holdes utenfor, så varianter kastet fra den samme koden er ett unntak. Uten stack trace grupperer meldingen det, som over, og kortnumre skrevet i grupper, amerikanske Social Security-numre og telefonnumre, også internasjonale, tas også ut, så `Invalid SSN 123-45-6789 on file` og `Invalid SSN 987-65-4321 on file` er ett unntak, og det samme er `call +44 20 7946 0958 failed` og `call +49 30 123456 failed`. Unntak registrert før denne grupperingen beholder sin.
- **En ny forekomst gjenåpner et løst unntak.** Skjer det igjen etter at du løste det, holdt ikke rettingen, og unntaket merkes som **Regresjon**. En forekomst fra før du løste det, som først når OneUptime senere, gjenåpner det ikke.
- **Et arkivert unntak forblir arkivert.** De nye forekomstene telles fortsatt, men de sender ikke lenger varsler.

> [!TIP]
> For å holde en forventet feil utenfor unntakssporingen, som ugyldig inndata tjenesten din avviste, setter du attributtet `error.class` til `user-error` eller `expected-denial` på spannets unntakshendelse. Da registrerer ikke OneUptime noe unntak for den.

## Før du begynner

- **Spans eller logger som kommer inn.** Instrumenter tjenestene dine med [OpenTelemetry](/docs/telemetry/open-telemetry). Fanen **Oppsettveiledning** viser koden for språket ditt.
- **En rolle som kan lese telemetri.** Prosjekteier, Prosjektadministrator, Prosjektmedlem, Leser, Telemetriadministrator, Telemetrimedlem eller Telemetrileser, eller en egendefinert rolle med tillatelsen Read Exceptions. Å løse og arkivere krever Prosjekteier eller Prosjektadministrator, eller tillatelsen Edit Exceptions.

## Gå gjennom listen

:::steps
### Åpne unntak

Gå til **Produkter → Observerbarhet → Unntak**. Merket på fanen **Unntak** teller de uløste problemene, og listen åpnes på unntakene under **Uløst**.

### Velg en status

Bytt mellom **Uløst**, **Løst**, **Arkivert** og **Alle**. Diagrammet over listen viser hvor mange forekomster som var **Uhåndtert**, og hvor mange som var **Håndtert** over tid. En rad merket **Regresjon** kom tilbake etter at den ble løst, og en merket **Ny** ble sett første gang i løpet av de siste 24 timene.

Hver rad viser også hvor mange brukere unntaket rammet i det valgte tidsrommet, og et lite diagram over forekomstene i tidsrommet. En forekomst angir brukeren sin med attributtet `user.id`, `enduser.id` eller `enduser.pseudo.id` på unntakshendelsen, dens span eller loggpost eller dens ressurs; forekomster som ikke angir noen bruker, telles ikke. En bruker-ID som en rensingsregel har skjult, telles aldri som en bruker. En hashet ID telles likevel én gang, som en skjult bruker; forekomster der ID-en er sladdet eller maskert, telles som hendelser med en skjult bruker, siden de ikke kan skilles fra hverandre.

### Velg hva som teller som et problem

**Problemer**, som er standard, skjuler brukerfeil og forventede avvisninger, slik at listen viser det som trenger retting. **Brukerfeil** viser bare dem, og **Alle** viser alle unntak.

### Søk og filtrer

Skriv et søk som `type:TypeError env:production`, se [Søkesyntaks](/docs/telemetry/search-syntax#unntak), eller klikk på en verdi i sidepanelet **Filtre**: en tjeneste, en vert eller en annen ressurs, en **Unntakstype**, et **Miljø** eller en **Error Class**. Klikk på minustegnet ved siden av en verdi for i stedet å utelate de unntakene. **Tildelt meg** viser bare unntakene som er tildelt deg, og sorteringsmenyen ordner listen etter **Sist sett**, **Først sett** eller **Flest hendelser**.

**Lagrede visninger** tar vare på listen under et navn, for alle i prosjektet: søket, filtrene, tidsintervallet, statusen, hva som teller som et problem, **Tildelt meg**, sorteringen og sidestørrelsen. En visning med **Tildelt meg** viser hver person unntakene som er tildelt dem, og **Fjern visning** setter listen tilbake slik den åpnes først. Sidens adresse navngir visningen du valgte, så en lenke du deler åpner den. Ellers fungerer lagrede visninger som i [Loggutforsker](/docs/telemetry/logs-explorer#lagre-en-visning).

### Åpne et unntak

Klikk på en rad for å åpne siden til unntaket.
:::

## Siden til et unntak

Alle sidene til et unntak åpnes under den samme overskriften: typen og meldingen, statusen, om det ble håndtert, feilklassen og miljøet, og opplysningene: hvor mange ganger det skjedde, når det først og sist ble sett, tjenesten og hvem det er tildelt. På alle sider bortsett fra **Innstillinger**, som har egne knapper, står **Løs** og **Arkiver** ved siden av opplysningene, og ⋯ ved siden av knappene inneholder **Løs i neste utgivelse** og **Opprett monitor**.

Sidemenyen på siden samler det du gjør med et unntak:

| Side | Hva den viser |
| --- | --- |
| **Oversikt** | **Hvor det skjedde**: linjen i koden din der det ble kastet. Utviklingen over tid, og den siste forekomsten: release, miljø, fingeravtrykk, span, spor og brukerøkt. Øverst OneUptime AIs forklaring av hva som skjedde, når AI er på. |
| **Stack trace** | Rammene i stakken. For nettleserkode de opprinnelige filene og linjene, når du har lastet opp [Source maps](/docs/telemetry/source-maps) for releasen. |
| **Forekomster** | Hver forekomst, med tidspunkt, melding og sporet den skjedde i. |
| **Kontekst** | Attributtene til den siste forekomsten, øktopptaket når det finnes, og trinnene som førte frem til den. |
| **Logger** | Loggene som ble skrevet rundt den siste forekomsten. |
| **Fiks med AI** | Én AI-oppgave som retter unntaket med en pull request, og de andre foldet inn under den. |
| **Innstillinger** | Løs eller arkiver unntaket. Den ligger under **Administrer**, som er lukket i starten. |
| **Revisjonslogger** | Hvem som løste, arkiverte, tildelte eller slo sammen unntaket, og når. Den ligger også under **Administrer**. |

**Hvor det skjedde** viser den første rammen fra din egen kode, det mest sannsynlige stedet der feilen ble kastet: den opprinnelige filen og linjen når en source map har løst den opp, koden rundt den når mappen inneholder koden, og opptil tre rammer fra koden din som kalte den. Uten noen ramme i din egen kode viser kortet den innerste rammen i stack tracen. **Vis hele stack tracen** åpner alle rammene på **Stack trace**. Når den siste forekomsten ikke registrerte strukturerte rammer, viser kortet de første linjene i stack tracen som de er (de siste linjene i en Python-traceback, der feilen står), og et unntak uten stack trace har ikke noe kort.

## Løs, gjenåpne og arkiver

Knappene øverst på siden til unntaket og ⋯ ved siden av dem, siden **Innstillinger** og menyen ⋯ på raden i listen endrer statusen:

| Handling | Når du bruker den | Hva som skjer etterpå |
| --- | --- | --- |
| **Løs** | Du har rullet ut rettingen. | Det forlater listen **Uløst**. En ny forekomst gjenåpner det. |
| **Løs i neste utgivelse** | Rettingen kommer i din neste utgivelse. | Det forlater listen **Uløst**. Forekomster fra utgivelsen det sist ble sett i, gjenåpner det ikke, men en fra en hvilken som helst annen utgivelse gjør det. |
| **Gjenåpne** | Rettingen virket ikke. | Det er uløst igjen. |
| **Arkiver** | Det er støy du ikke tenker å rette. | Det forlater listen. Nye forekomster telles, men sender ikke lenger varsler. |
| **Fjern fra arkivet** | Du vil høre om det igjen. | Det er tilbake i listen det hører hjemme i. |

**Løs i neste utgivelse** ligger i ⋯ øverst på siden til unntaket, i radens meny ⋯, under **Massehandlinger** og på **Innstillinger**, så lenge forekomstene av unntaket oppgir utgivelsen sin: ressursattributtet `service.version`.

**Innstillinger** viser hvem som sist løste eller arkiverte unntaket, og når. Knappene der heter **Merk som løst** eller **Merk som uløst**, og **Arkiver** eller **Fjern fra arkivet**.

For å endre flere samtidig krysser du av radene deres i listen, eller boksen over radene for alle unntak på siden, og bruker de samme handlingene under **Massehandlinger**. Når alle unntak på siden er krysset av, tilbyr linjen over radene å velge alle unntak som samsvarer med listens søk og filtre, på alle sider, opptil 10 000 om gangen; en handling spør da før den endrer dem. Resultatet viser hvilke unntak som ble endret, hvilke som ble latt være, og hvorfor.

**Tildel**, under **Ansvarlig** i unntakets overskrift, gir det til én person eller ett team; klikk på navnet for å gi det til noen andre, og på × ved siden av navnet for å oppheve tildelingen. Hver rad viser hvem den tilhører, menyen ⋯ tilbyr **Tildel meg**, og **Tildel til…** under **Massehandlinger** tildeler flere samtidig. Personen det tildeles, eller hvert medlem av teamet, får en varsling slik raden **Unntak tildelt meg** i deres [Varslingsinnstillinger](/docs/notifications/notification-settings) sier; den som tildelte det, får ikke noe.

**Opprett monitor**, i ⋯ øverst på siden til unntaket, åpner en ny [unntaksmonitor](/docs/monitor/exceptions-monitor) for typen til dette unntaket i tjenesten det kommer fra, slik at du blir varslet når det skjer igjen. Den vises bare for dem som kan opprette monitorer.

**Aktivitet** nederst i unntakets **Oversikt** viser hvem som endret det og når, nyeste først: hvem som løste, gjenåpnet, arkiverte eller tildelte det, slo sammen et annet unntak med det eller delte opp et, og når det kom tilbake etter at det var løst. Hver endring står der, gjort på unntakets side, i listen, under **Massehandlinger**, via API-et eller av OneUptime selv, og en endring gjort med en API-nøkkel bærer nøkkelens navn.

## Feilklasser

Hvert unntak har en feilklasse, som sier hvem sitt problem det er. OneUptime AI setter den når den går gjennom en innsikt om unntaket, som et nytt unntak eller et som øker kraftig: se [AI SRE](/docs/ai/ai-sre#innsikt-proaktiv-oppdagelse). Et unntak den ikke har gått gjennom, forblir `unknown`.

| Klasse | Hva den betyr | I **Problemer** |
| --- | --- | --- |
| `code-fault` | En feil i koden. Den eneste klassen AI retter på egen hånd. | Ja |
| `infrastructure` | Et tidsavbrudd, en brutt forbindelse eller oppbrukte ressurser. | Ja |
| `unknown` | Ikke klassifisert ennå. | Ja |
| `user-error` | Resultatet av ugyldig inndata fra en bruker. | Nei |
| `expected-denial` | En kontroll som gjør jobben sin, som en avvist pålogging. | Nei |

Med **Arkiver forventede unntak** slått på, i innstillingene for AI-innsikt, arkiveres unntak som gjennomgangen finner ut er forventede avvisninger, for deg.

## Forklar det med AI

Øverst på et unntaks **Oversikt** spør **Forklar med OneUptime AI** OneUptime AI om hva som gikk galt. Den leser stack trace, sporet og loggene for den siste forekomsten og tjenestens utrullinger rundt tidspunktet da unntaket begynte, og svarer i kortet **Hva som skjedde**:

| Del | Hva den sier |
| --- | --- |
| **Hva som skjedde** | En setning eller to, hvor sikker OneUptime AI er, og hvor feilen ligger: koden, en avhengighet, infrastrukturen, ugyldig inndata eller konfigurasjonen. |
| **Sannsynlig rotårsak** | Årsaken og rammen, spanet, logglinjen eller utrullingen som viser den. |
| **Foreslått retting** | Hva som må endres. |
| **Hvor du bør se** | Rammene i stack trace du bør åpne først. |
| **Neste steg** | Høyst tre steg for å bekrefte eller rette det. |

Forklaringen lagres på unntaket, så den neste som åpner det leser den med en gang, og **Forklar på nytt** ber om en ny. **Fiks med AI** åpner unntakets side **Fiks med AI**, og **Still et oppfølgingsspørsmål** åpner Ask AI om unntaket.

ID-er, e-post- og IP-adresser og tokener fjernes fra alt som sendes, og av et spans attributter sendes bare noen få, som ruten og statuskoden. Forklaringen bruker prosjektets LLM-leverandør og AI-kreditter og tilbys ikke mens **Aktiver AI** er av. Alle som kan lese unntaket, kan be om en.

Under kortene viser **Lignende unntak** opptil fem andre unntak som ligner på dette: med **Samme melding** når verdiene er tatt ut, med **Samme sted i koden** i koden din, eller med **Lignende melding** med de fleste av de samme ordene. Én årsak kan havne i flere unntak, så **Sjekk med OneUptime AI** sier om hvert om det er **Sannsynligvis den samme feilen**, **En relatert feil** eller **En annen feil**, og hvorfor. Sjekken bruker prosjektets AI-kreditter og tilbys ikke mens **Aktiver AI** er av. Svaret lagres til neste forekomst.

Slå et som OneUptime AI kaller **Sannsynligvis den samme feilen**, og som hører til samme tjeneste, sammen med dette unntaket med **Slå sammen** ved siden av: forekomstene, de hittil og hver ny, telles fra da av på dette unntaket og vises på siden dets, og det forsvinner fra listen. **Slått sammen med dette unntaket** nedenfor viser hva som er slått sammen, og **Del opp** ved siden av hvert, eller på et sammenslått unntaks egen side, gir det tilbake sin egen plass i listen, med forekomstene siden. Å slå sammen og dele opp krever tillatelse til å redigere unntak. Hvem som slo sammen et unntak, og hvem som delte det opp igjen, står på siden **Revisjonslogger** for unntaket; unntaket det ble slått sammen med, får ingen oppføring, for ingenting noen har stilt inn på det, er endret.

## Rett det med AI

Siden **Fiks med AI** begynner med én oppgave, som du starter med **Fiks med AI**. Den kjører som en AI-oppgave som åpner en pull request i kodelageret ditt, og hva pull requesten gjør, avhenger av unntakets [feilklasse](#feilklasser):

| Feilklasse | Hva pull requesten gjør |
| --- | --- |
| `user-error` eller `expected-denial` | Håndterer feilen bedre, uten å endre hva koden gjør: sjekker inndataene tidligere med en tydelig melding, holder brukerdata ute av meldingen og merker feilen som håndtert. |
| Enhver annen, eller ikke klassifisert ennå | Finner rotårsaken i koden din og retter den. |

Tre trinn under den forklarer hvordan den virker: den leser stack tracen og finner koden som kastet unntaket, endrer den koden i kodelageret ditt på en egen branch, og åpner en pull request som du kan gå gjennom. Ingenting endres før du fletter den. Når den har kjørt, heter knappen **Fiks på nytt**, eller **Prøv igjen** når forsøket mislyktes eller ikke fant noen retting.

Delen **Andre AI-oppgaver**, foldet inn under den, åpner de andre pull requests med **Start**:

| Oppgave | Hva pull requesten gjør |
| --- | --- |
| **Rett koden** | Retter rotårsaken. Den står i listen når **Fiks med AI** håndterer en forventet feil. |
| **Håndter feilen bedre** | Håndterer en forventet feil bedre, som over. Den står i listen når **Fiks med AI** retter koden. |
| **Skriv en regresjonstest** | Legger til en test som gjenskaper unntaket og feiler til feilen er rettet. Den retter ikke selve feilen. |

AI trenger tre ting først: en LLM-leverandør, et tilkoblet lager (på GitHub, GitLab, Forgejo eller Gitea, eller en hvilken som helst Git-server), og en AI-agent på nett som kjører oppgaven. Siden sjekker hver av dem og lenker til det som mangler. Oppgavene står på pause mens unntaket er løst eller arkivert. Se [Kode](/docs/ai/ai-agent). Å starte en oppgave krever tillatelse til å redigere lageret den jobber i: Den som bare kan lese unntaket, ser oppgavene, men kan ikke starte noen.

## Finn og rett nye og økende unntak med AI

Hvert 15. minutt går OneUptime gjennom unntakene dine etter nye, etter dem som plutselig skjer langt oftere, og etter tjenester der unntakene ikke har noen stack trace, og registrerer det den finner som KI-innsikt, med bevisene. Deretter undersøker OneUptime AI hvert funn som vedvarer, og åpner en pull request for hvert den kan rette når retting er slått på. Ingenting flettes noen gang: teamet ditt gjennomgår hver pull request.

| Funn | Når OneUptime registrerer det | Pull requesten |
| --- | --- | --- |
| **Nytt unntak** | Et unntak som ble sett for første gang i løpet av de siste 48 timene, som har skjedd 3 ganger eller mer og fortsatt skjer. I en tjenestes første 24 timer, når ingen ennå kan si hvilke av feilene dens som er nye, kreves 50 eller mer. Et unntak som kommer tilbake etter at OneUptime har lukket funnet, får et nytt. | Retter unntaket, eller håndterer det bedre. |
| **Topp i unntak** | Et unntak som ble sett for første gang for mer enn 48 timer siden, og som har skjedd 10 ganger eller mer i løpet av den siste timen, med 5 ganger eller mer sin timerate fra de 24 timene før. | Retter unntaket, eller håndterer det bedre. |
| **Manglende stack trace** | Unntakene en tjeneste registrerte det siste døgnet har ingen stack trace og har til sammen skjedd 20 ganger eller mer. | Får tjenesten til å registrere en stack trace med hvert unntak. |

Pull requesten for et nytt eller økende unntak er unntakets egen AI-oppgave, den som siden **Fiks med AI** til unntaket starter, og den venter til OneUptime AI har undersøkt funnet. Finner den koden som har skylden (`code-fault`), retter pull requesten den, slik **Rett koden** gjør. Finner den en forventet feil (`user-error` eller `expected-denial`), håndterer pull requesten feilen bedre, slik **Håndter feilen bedre** gjør. Enhver annen konklusjon åpner ingen pull request av seg selv. Med **Arkiver forventede unntak** slått på arkiveres en forventet avvisning i stedet og får ingen pull request.

OneUptime AI åpner bare selv en for et unntak som er kastet i din egen kode: et unntak der stack tracen har en ramme fra koden din, og ikke bare rammer fra biblioteker eller kjøretidsmiljøet. En pull request som noen lukket uten å flette den, setter de automatiske på pause for det unntaket. Alle kan fortsatt be om hvilken som helst av dem med **Fiks med AI** på funnet.

### Slå det på

**Unntak → KI → Innstillinger** har to brytere: **Finn nye og økende unntak**, på som standard for alle prosjekter (skrivebeskyttet; endrer ingen kode), og **Rett nye og økende unntak med pull-forespørsler**, av til du slår den på. Så lenge **Finn nye og økende unntak** er av, hører nye og økende unntak som før til KI-innsikt: se [AI SRE](/docs/ai/ai-sre#innsikt-proaktiv-oppdagelse). Når **Aktiver AI** er av, blir de fortsatt funnet, men OneUptime AI gjør ingenting med dem. For å åpne pull requests trenger OneUptime AI et kodelager koblet til i [Kode](/docs/ai/ai-agent): siden sier først hva som mangler. Koden i hvert kodelager endres på Runneren kodelageret velger i Kode.

OneUptime AI åpner selv høyst 5 pull requests per dag (UTC), for all telemetrien den retter samlet, én for hvert funn, og aldri flere enn et kodelagers grense for åpne AI-pull requests.

### AI-regler

Uten regler undersøker OneUptime AI hvert unntak den finner, og åpner en pull-forespørsel for hvert den kan rette mens retting er slått på. **AI-regler** under **Flere innstillinger** snevrer det inn, i tre trinn:

| Trinn | Hva det avgjør |
| --- | --- |
| **Treff** | Hvilke tjenester: de valgte, de med bestemte etiketter eller de der navnet passer til et mønster. |
| **Undersøke** | **Med en gang**, eller **Bare hvis fortsatt funnet etter en ventetid**: et unntak som forsvinner i ventetiden, blir ikke undersøkt. |
| **Rettelse** | **Ikke rett**, **Spør før retting** eller **Rett uten å spørre**. Å spørre først overlater pull requesten til en person: funnet tilbyr **Fiks med AI**. |

Under **Flere felt** velger en regel kodelagrene, MCP-serverne og LLM-leverandøren OneUptime AI kan bruke for den. Er ingenting valgt, kan den bruke alle, og prosjektets standard LLM-leverandør. Regelens **AI-kontekst** er [notater om det den samsvarer med](/docs/ai/ai-context#en-ai-regels-egne-notater), som OneUptime AI leser etter prosjektets.

### Se hva den gjorde

- **Unntak → KI → Innsikt** viser hva OneUptime fant, hvert funn med bevisene, rammene fra koden din i stack tracen medregnet. **View Exception Group** åpner unntaket, og for en tjenestes manglende stack traces åpner **Åpne i Unntak** de uløste unntakene dens fra det siste døgnet.
- **Unntak → KI → Aktivitet** viser hver undersøkelse og hver pull request, nyeste først, med status for hver og hva hver undersøkelse fant. En pull request sier hvordan oppgaven i Code står nå: en retting som ble bedt om på nytt med Prøv igjen etter at den mislyktes, står ikke lenger som mislykket og viser hvilken pull request den åpnet.
- Pull requesten sier hvorfor den ble åpnet, med en lenke til funnet. Den for et nytt eller økende unntak lenker også til unntaket og vises på siden **Fiks med AI** til unntaket. I Kode nevner oppgaven unntaket den retter, eller funnet den kom fra.

## Innsikt i unntak

Fanen **Innsikt** teller unntakene dine under **Uløst**, **Løst** og **Arkivert** og løsningsraten din, og viser de vanligste unntakene, tjenestene de rammer og de som sist ble sett.

**Hva er nytt** øverst i fanen ber OneUptime AI med **Oppsummer med OneUptime AI** om å oppsummere unntakene som først ble sett de siste 24 timene, og de som kom tilbake etter at de var løst: noen setninger om alle, deretter hvert på én linje, det mest presserende først, med en lenke til unntaket. Oppsummeringen skrives når du ber om den, og lagres til neste forekomst, så det koster ingenting å spørre igjen; den bruker prosjektets AI-kreditter og tilbys ikke mens **Aktiver AI** er av.

## Feilsøking

:::details Et unntak jeg nettopp kastet, er ikke i listen
Sjekk visningen først: **Problemer** skjuler brukerfeil og forventede avvisninger, så velg **Alle**. Utvid deretter tidsintervallet, og kontroller at unntaket ble registrert på et span eller i en logg med en stack trace.
:::

:::details Én feil vises som flere unntak
Fingeravtrykket inkluderer meldingen og stack trace. Når de er forskjellige, for eksempel når en melding inneholder et kort tall eller et navn som endrer seg ved hvert kall, er hver variant et eget unntak. Nye unntak grupperes i stedet etter funksjonene i din egen kode, eller etter en melding uten kort-, Social Security- og telefonnumre, så dette gjelder mest unntak registrert før; slå sammen to som er den samme feilen fra **Lignende unntak**. En scrub-regel deler ikke et unntak: det grupperes etter det det sa før reglene kjørte. Et unntak funnet i logger som en regel delte i to i en tidligere versjon av OneUptime, forblir delt. Så snart en ny forekomst kommer, er begge merket **Delt** i listen over unntak, og siden til hvert av dem nevner det andre: der gjør **Slå sammen unntak** dem til ett igjen, uten OneUptime AI. Det eldste av de to beholdes, og **Del opp** angrer det.

Slå på **Delt av en scrub-regel** ved siden av **Tildelt meg** for å vise bare disse parene: hvert par står da én gang i listen, ved unntaket regelen delte fra, og diagrammet og tallene i sidepanelet teller bare de unntakene. Knappen vises så lenge prosjektet har et par å slå sammen, med antallet av dem listen har i sin status, sitt tidsintervall og sine filtre, og lagrede visninger og lenker husker den.

Når OneUptime ikke kan lese hvilket unntak en forekomst hører til, prøver det igjen og teller forekomsten så snart det kan: det lager aldri et unntak nummer to for en feil det allerede har. Et unntak som en tidligere versjon av OneUptime laget to ganger på den måten, der det andre varslet som et nytt unntak, slås sammen med det første igjen ved neste forekomst, eller etter en oppgradering når feilen aldri skjer igjen: det eldste beholdes, ingenting varsler, og **Del opp** angrer det. Et par OneUptime ikke kan bevise er én feil, for eksempel et der en scrub-regel har endret teksten, forblir to: slå dem sammen fra **Lignende unntak**.
:::

:::details Et unntaks fingeravtrykk endret seg
Når en scrub-regel skjuler en del av det et unntaks fingeravtrykk ble laget av, for eksempel et kortnummer i meldingen, kunne alle som leser unntaket, hashe gjetninger på den skjulte verdien og sammenligne dem med fingeravtrykket. Derfor flytter OneUptime unntaket ved neste forekomst regelen endrer, til et fingeravtrykk med en nøkkel som tilhører prosjektet ditt. Det forblir det samme unntaket, med status, tildeling, historikk og tellinger. Forekomstene registrert før beholder det gamle fingeravtrykket til oppbevaringen deres går ut, og siden til unntaket viser dem fortsatt; deretter slettes det gamle fingeravtrykket. En verdi OneUptime tar ut før fingeravtrykket lages, for eksempel en e-postadresse, endrer ingenting. Et unntak fra et Java-program som en tidligere versjon av OneUptime grupperte etter en klasse JVM-en lager mens programmet kjører, for eksempel `$Proxy45`, flyttes på samme måte ved neste forekomst: slike navn er nye etter hver omstart, så de teller ikke lenger.
:::

:::details Et løst unntak kommer stadig tilbake
En ny forekomst gjenåpner et løst unntak med vilje: feilen skjer fortsatt. Kontroller at rettingen nådde releasen som rapporterer den, eller arkiver unntaket hvis du ikke lenger vil høre om det. Hvis gamle pods av utgivelsen fortsetter å rapportere det under en utrulling, bruker du **Løs i neste utgivelse** i stedet.
:::

## Neste steg

:::cards
- [Unntak-monitor](/docs/monitor/exceptions-monitor): Få varsel når unntak øker kraftig.
- [Source maps](/docs/telemetry/source-maps): Lesbare stack traces for nettleserkode.
- [Kode](/docs/ai/ai-agent): Hvordan AI retter kode og åpner pull requests.
- [Sporutforsker](/docs/telemetry/traces-explorer): Se forespørselen et unntak skjedde i.
:::
