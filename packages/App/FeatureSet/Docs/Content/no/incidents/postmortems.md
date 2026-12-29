# Etteranalyser

En etteranalyse er gjennomgangen etter en hendelse: hva som skjedde, hvorfor, hva det kostet brukerne dine og hva som endres nå. I OneUptime skriver du den på selve hendelsen. Teamet ditt skriver den sammen: alle som har den åpen, ser hver endring mens den skrives, og kan kommentere ordene i den og nevne personene den trenger. Den kan starte fra din egen mal eller fra et utkast fra OneUptime AI, og den kan publiseres på statussiden din som hendelsens avsluttende oppdatering. Hver etteranalyse har også en status, og **Hendelser → Etteranalyser** viser etteranalysen for hver hendelse, slik at du ser hvilke som fortsatt mangler.

:::cards
- [Skriv en etteranalyse](#skriv-en-etteranalyse): På hendelsens side Etteranalyse, sammen og live.
- [Kommenter og nevn personer](#kommenter-og-nevn-personer): Diskuter ordene i den, og få med personene den trenger.
- [Versjonshistorikk](#versjonshistorikk): Hver tidligere versjon, for å sammenligne og gjenopprette.
- [Start fra en mal eller et KI-utkast](#start-fra-en-mal-eller-et-ki-utkast): Din disposisjon, eller en som OneUptime AI fyller ut.
- [Publiser den på statussiden din](#publiser-den-på-statussiden-din): Vis den til kundene og varsle abonnenter én gang.
- [Følg hvor langt hver etteranalyse har kommet](#følg-hvor-langt-hver-etteranalyse-har-kommet): Ikke startet, Utkast, Fullført eller en status du lager selv.
- [Se alle etteranalyser](#se-alle-etteranalyser): Filtrer etter eier, alvorlighetsgrad og status for å finne dem som fortsatt mangler.
- [Følg opp handlingspunkter](#følg-opp-handlingspunkter): Hva teamet skal gjøre, hvem som eier hvert punkt, og hva det ble til.
- [Etteranalyser for episoder](#etteranalyser-for-episoder): Én gjennomgang for en gruppe hendelser.
:::

## Slik blir en etteranalyse til

En etteranalyse har tre deler, alle på hendelsen: det den sier, som teamet ditt skriver sammen og OneUptime tar vare på som hendelsens etteranalysenotat, i Markdown; vedleggene, som skjermbilder og rapporter; og om den vises på statussiden din. De ligger på hendelsens side **Etteranalyse**, under **Undersøkelse** i sidemenyen. Det den sier, står på kortet **Etteranalyse**, sammen med kommentarene og de tidligere versjonene; vedleggene og statussiden ligger på kortet **Publisering** under det. En etteranalyse har også en status, som sier hvor langt den har kommet, og eiere: hendelsens eiere.

```mermaid title="Fra en løst hendelse til en publisert etteranalyse"
flowchart TB
    R["Hendelsen er løst"] --> A["OneUptime AI skriver et<br/>utkast, når utkast<br/>er slått på"]
    R --> W["Eller du begynner: tom,<br/>mal eller KI"]
    A --> E["Teamet ditt skriver den<br/>sammen"]
    W --> E
    E --> P{"Publisere på<br/>statussiden?"}
    P -->|"Ja"| S["Statussiden viser den"]
    S --> N["Abonnentene får<br/>beskjed én gang"]
    P -->|"Nei"| K["Den blir i teamet ditt"]
```

## Skriv en etteranalyse

:::steps
### Åpne etteranalysen

Åpne hendelsen, og klikk på **Etteranalyse** under **Undersøkelse** i sidemenyen. Kortet **Etteranalyse** viser etteranalysens **Status** og **Eiere**, og under dem faktaene den skrives ut fra, hentet fra hendelsen: **Alvorlighetsgrad**, når den **Startet**, og **Tid til bekreftelse** og **Tid til løsning**. Mens hendelsen fortsatt er åpen, vises det også hvor lenge den har vart så langt (**Varte**). Når den er løst, vises **Varte** bare hvis den ble gjenåpnet og løst på nytt, for ellers er varigheten den samme som tiden til løsning. **Legg til eiere** ved siden av eierne gjør en person eller et team i prosjektet til eier av hendelsen der og da.

### Begynn å skrive

Klikk i etteranalysen, under faktaene, og skriv. Merk ord for å formatere dem: en meny over dem, eller under dem på en berøringsskjerm, tilbyr **Fet**, **Kursiv**, **Gjennomstreket**, **Kode** og **Lenke**. Overskrifter, lister, oppgavelister, tabeller og sitater er blokker. Skriv `/` for å legge til en blokk: **Hendelsestidslinje** setter inn hendelsens tilstandsendringer og notater som en tabell, eldste først, og **Seksjoner for etteranalyse** seksjonene en etteranalyse svarer på, fra sammendraget til lærdommene, hver med en linje som sier hva som hører hjemme der. Så lenge etteranalysen er tom, tilbyr **Begynn med**, under den, det samme, og i tillegg en mal eller et utkast fra OneUptime AI: se [Start fra en mal eller et KI-utkast](#start-fra-en-mal-eller-et-ki-utkast).

Klikk på en lenke for å følge den: et kort under den viser hvor den fører, og et klikk på adressen åpner den i en ny fane. Ved siden av adressen endrer **Rediger lenke** hvor den fører, og **Fjern lenke** lar ordene stå igjen som vanlig tekst. Ctrl+klikk (⌘+klikk på en Mac) eller et klikk med midtre museknapp åpner en lenke med en gang, det samme gjør Alt+Enter (⌥↵ på en Mac) med markøren i lenken. Alle som bare kan lese etteranalysen, åpner en lenke med et klikk.

### Skriv den sammen

Alle som har etteranalysen åpen, kan skrive den samtidig: hver endring vises for de andre mens den skrives, med markøren og navnet til den som skriver. Kortets overskrift viser hvem andre som har den åpen, og om endringene dine er tatt vare på: **Lagrer…**, deretter **Lagret**.

### Legg til bilder

Lim inn et skjermbilde der det hører hjemme, eller dra bilder dit fra datamaskinen din. Du kan også skrive `/` og velge **Last opp bilde**. Et bilde kan være på opptil 10 MB. De andre ser det noen sekunder etter at det er lastet opp. Klikk på et bilde for å endre størrelsen eller fjerne det.

Alle som kan lese etteranalysen, ser bildene i den: teamet ditt og, når etteranalysen er publisert der, de besøkende på statussiden din.

### Legg ved filer

Rapporter, tidslinjer og andre filer hører hjemme på kortet **Publisering**, under etteranalysen: klikk på **Rediger publisering**, legg dem til under **Vedlegg til etteranalyse**, og klikk på **Lagre endringer**.
:::

Det finnes ingen Lagre-knapp: hver endring tas vare på mens den skrives. Hendelsens etteranalysenotat oppdateres tre sekunder etter at skrivingen stopper opp, og minst hvert 20. sekund mens den pågår, slik at statussiden, OneUptime AI og API-et leser det teamet ditt skrev. De første ordene flytter etteranalysens status fra **Ikke startet** til **Utkast**: se [Slik flytter en etteranalyse seg](#slik-flytter-en-etteranalyse-seg).

En redigeringsøkt avsluttes når ingen har redigert etteranalysen på to minutter. En økt som endret den, registreres én gang i hendelsens feed, med etteranalysen slik den lyder da, og postes i hendelsens Slack- eller Microsoft Teams-kanal hvis den har en. Den tas også vare på som en versjon: se [Versjonshistorikk](#versjonshistorikk). Så lenge etteranalysen ikke er publisert, får ingen abonnent på statussiden høre om den. The entry is one line with a link to the postmortem, rather than the postmortem itself.

Å skrive en etteranalyse krever rollen Prosjekteier, Prosjektadministrator, Prosjektmedlem, Hendelsesadministrator eller Hendelsesmedlem, eller en egendefinert rolle med tillatelsen Edit Incident. Alle som kan lese hendelsen, kan lese etteranalysen. Den som ikke kan skrive den, ser **Kun visning** i kortets overskrift, og etteranalysen slik den er skrevet.

For å skrive uten noe annet på skjermen klikker du på **Fullskjerm**, den kvadratiske knappen ved siden av **⋯** i kortets overskrift, eller i menyen **⋯**. Etteranalysen fyller da vinduet, under en linje øverst som navngir hendelsen og hele tiden viser hvem andre som har den åpen, om endringene dine er tatt vare på, kommentarene og menyen **⋯**. På en bred skjerm blir kommentarene stående ved siden av etteranalysen og blar med. Ingenting åpnes på nytt på vei inn eller ut: ordene du leste, blir der de var, og det samme gjør en kommentar du holdt på å skrive. **Avslutt fullskjerm**, eller Esc, tar den tilbake til siden; en Esc som lukker en meny, en dialog eller listen `/`, gjør bare det. Alle som kan lese etteranalysen, kan lese den i fullskjerm.

## Kommenter og nevn personer

Diskuter etteranalysen der den skrives. **Kommentarer**, ved siden av etteranalysen på en bred skjerm og ellers under den, viser de åpne trådene: først de som gjelder ord i etteranalysen, i den rekkefølgen ordene kommer, deretter de som gjelder hele etteranalysen. Panelet vises mens det finnes åpne tråder, og knappen med antallet deres i kortets overskrift, **Vis kommentarer** eller **Skjul kommentarer**, viser og skjuler det.

Ved siden av en lang etteranalyse blar kommentarene med mens du leser: trådene om teksten på skjermen kommer til syne, med en strek langs kanten. Blar du i kommentarene eller åpner en tråd, blir de der de er til du blar i etteranalysen igjen; et svar du holder på å skrive, er synlig til du publiserer det. **3 tråder ovenfor** og **4 tråder nedenfor**, over og under listen, teller de åpne trådene som ikke vises, og et klikk går til dem.

- For å kommentere noen ord merker du dem og klikker på **Kommentar** i menyen over dem. Ordene forblir uthevet mens tråden er åpen: klikk på dem for å åpne tråden, eller klikk på tråden for å finne dem: de kommer til syne og lyser opp et øyeblikk.
- For å kommentere hele etteranalysen klikker du på **Kommenter etteranalysen**, plussknappen øverst i **Kommentarer**. På en etteranalyse som ingen har kommentert ennå, åpner **Vis kommentarer** panelet **Kommentarer** med feltet for den første kommentaren.
- **Svar** under en tråd svarer på den, og **Løs**, haken på trådens første kommentar, lukker den. **Vis løste tråder** viser de lukkede, hver med hvem som løste den, og **Gjenåpne**, der **Løs** var, åpner en igjen.
- I menyen **⋯** for en kommentar kan forfatteren redigere den med **Rediger**, og forfatteren, en Prosjekteier eller en Prosjektadministrator kan slette den med **Slett**. Sletter du kommentaren som starter en tråd, slettes også svarene på den.

For å nevne noen skriver du `@` og en del av navnet, i etteranalysen eller i en kommentar, og velger personen blant personene i prosjektet. Personen får beskjed på e-post og push, med ordene rundt omtalen og en lenke til etteranalysen, med mindre vedkommende endrer innstillingen **Nevnt i en etteranalyse** under **Brukerinnstillinger → Varslingsinnstillinger**, på fanen **Hendelser**.

- En kommentar varsler personene den nevner, innen et minutt, hver av dem én gang, også når den redigeres senere.
- Etteranalysen varsler dem når redigeringsøkten avsluttes, så et navn som skrives og slettes igjen, varsler ingen, og den som den har nevnt før, varsles ikke på nytt. The message names the person who mentioned them, even when others edited the postmortem after them.
- Bare medlemmer av prosjektet som kan lese hendelsen, får beskjed, aldri personen som nevnte dem.

Å kommentere krever rollen Prosjekteier, Prosjektadministrator, Prosjektmedlem, Hendelsesadministrator eller Hendelsesmedlem, eller en egendefinert rolle med den tilsvarende tillatelsen for kommentarer på etteranalyser: Create Postmortem Comment for å kommentere og svare, Edit Postmortem Comment for å redigere dine egne kommentarer og løse eller gjenåpne tråder, og Delete Postmortem Comment for å slette dine egne. Å lese kommentarer krever det samme som å lese hendelsen. Kommentarene til en privat hendelse er, som hendelsen selv, bare synlige for brukerne som eier den, medlemmene av teamene som eier den, Prosjektadministratorer og Prosjekteiere.

## Versjonshistorikk

**Versjonshistorikk**, i menyen **⋯** på kortet **Etteranalyse**, viser etteranalysens tidligere versjoner, den nyeste først:

- én hver gang en redigeringsøkt som endret den, avsluttes, merket med når den ble avsluttet og hvem som redigerte den sist;
- én merket **Før den ble erstattet** hver gang en mal, et KI-utkast eller en gjenoppretting erstattet det den sa;
- de teamet ditt har lagret. For å lagre en skriver du et navn over **Lagre versjon**, for eksempel **Sendt til kunden**, og klikker på knappen: versjonen tar vare på etteranalysen slik den lyder nå.

Klikk på en versjon for å lese den: **Endringer siden da** viser linjene som er lagt til og fjernet siden, og **Slik den lød** viser versjonen slik den var. **Gjenopprett denne versjonen** får etteranalysen til å lyde slik den gjorde, for alle som skriver den. Det den sa rett før, tas først vare på som en versjon, så en gjenoppretting kan også angres.

For å bruke etteranalysen et annet sted åpner du den samme menyen **⋯**: **Kopier som Markdown** kopierer den slik den lyder nå, **Last ned Markdown** lagrer den som en fil oppkalt etter hendelsen, for eksempel `incident-42-postmortem.md`, og **Skriv ut eller lagre som PDF** åpner nettleserens utskriftsdialog, der du kan skrive den ut eller lagre den som PDF. Bare etteranalysen skrives ut: hendelsens navn og fakta den er skrevet ut fra, deretter det den sier, uten kommentarene. Skriver du ut siden fra nettleseren med Ctrl+P (⌘P på en Mac), skrives det samme ut. Alle som kan lese etteranalysen, kan gjøre alle tre.

Å lagre en versjon krever rollen Prosjekteier, Prosjektadministrator, Prosjektmedlem, Hendelsesadministrator eller Hendelsesmedlem, eller en egendefinert rolle med tillatelsen Create Postmortem Version, og å gjenopprette en krever i tillegg at man kan skrive etteranalysen. Å lese versjoner krever det samme som å lese hendelsen. En versjon endres aldri, og bare Prosjekteiere og Prosjektadministratorer kan slette en, via API-et.

## Start fra en mal eller et KI-utkast

**Bruk mal** og **Generate with AI** fyller ut etteranalysen for deg. De ligger i menyen **⋯** på kortet **Etteranalyse**, og i **Begynn med**, under etteranalysen, så lenge den er tom: **Bruk mal** så snart prosjektet har en mal for etteranalyse, og **Generate with AI** så lenge KI er slått på for prosjektet. En tom etteranalyse får malen eller utkastet med en gang, for alle som skriver den: les den, og endre den slik du ville endret dine egne ord. En skrevet etteranalyse spør først, med **Erstatte etteranalysen?**: **Erstatt** erstatter det den sier, for alle som skriver den, og tar vare på det den sa, i versjonshistorikken, merket **Før den ble erstattet**, slik at du kan gjenopprette det. Se [Versjonshistorikk](#versjonshistorikk).

### Bruk en mal

**Bruk mal** vises så snart prosjektet har en mal for etteranalyse. Du oppretter dem under **Hendelser → Innstillinger → Maler og notater → Postmortem-maler**: se [Postmortem-maler](/docs/incidents/settings#maler-for-etteranalyse). På OneUptime Cloud krever maler Growth-planen.

Klikk på **Bruk mal**, velg en under **Velg mal** i dialogen **Bruk obduksjonsmal**, og klikk på **Bruk mal**. Har prosjektet bare én mal, er den allerede valgt.

### Generer den med KI

Klikk på **Generate with AI**. Dialogen **Lag etteranalyse med AI** tilbyr en disposisjon under **Velg mal**: **Standard Postmortem**, **Detailed Technical Postmortem** eller **Brief Postmortem**, og deretter dine egne maler for etteranalyse. **Template Preview** viser disposisjonen, og du kan endre den før du genererer.

Klikk på **Generate with AI** nederst i dialogen. OneUptime AI leser hendelsen (beskrivelsen, rotårsaken og utbedringen, statustidslinjen, de offentlige og private notatene, meldingene i hendelsens Slack- eller Microsoft Teams-kanal og det som ble sagt i [samtalene](/docs/workspace-connections/video-calls#transkripsjoner-av-samtaler)) og skriver etteranalysen etter disposisjonen din. Den settes inn på samme måte som en mal.

Å generere krever at KI er slått på for prosjektet, under **Prosjektinnstillinger → KI → AI-funksjoner**, og en LLM-leverandør: se [LLM-leverandører](/docs/ai/llm-provider). Det krever også rollen Prosjekteier, Prosjektadministrator, Prosjektmedlem, Hendelsesadministrator eller Hendelsesmedlem, eller en egendefinert rolle med tillatelsen Edit Incident: den som kan skrive etteranalysen, kan også generere den.

### La OneUptime AI skrive et utkast når en hendelse løses

Med **Skriv utkast til etteranalyse når en hendelse er løst** slått på skriver OneUptime AI et utkast til etteranalysen hver gang en hendelse løses, lagrer det som notatet og poster det i hendelsens feed slik at teamet ditt kan gå gjennom det. Bryteren ligger under **Hendelser → KI → Innstillinger**, og den er slått på for nye prosjekter.

- Den erstatter aldri et notat som allerede er skrevet.
- Den skriver aldri i en etteranalyse som allerede er publisert, der utkastet ville nå statussiden uten gjennomgang.
- Når teamet ditt skriver eller publiserer etteranalysen mens utkastet blir laget, blir etteranalysen som den er. Utkastet tas vare på i [versjonshistorikken](#versjonshistorikk) som **Draft by OneUptime AI**, så du kan lese eller gjenopprette det, og hendelsens feed sier det.
- Den krever at KI er slått på for prosjektet, og stopper for dagen så snart prosjektet når de daglige KI-grensene sine. Se [Automatisk etteranalyse](/docs/ai/ai-sre#automatisk-etteranalyse).
- Er transkripsjonen av hendelsens samtale fortsatt på vei når hendelsen løses, venter den til OneUptime AI har lest den, slik at utkastet tar med det som ble sagt i samtalen: opptil seks timer mens leverandøren lager transkripsjonen. Se [Ta opp og transkribere hver samtale](/docs/workspace-connections/video-calls#ta-opp-og-transkribere-hver-samtale).

#### Velg hvilke hendelser som får et utkast, og malen det følger

Uten regler får hver løste hendelse et utkast i standardoppsettet til OneUptime AI. **Postmortem-regler**, under **Flere innstillinger** på samme side, endrer det:

- En regel samsvarer med **Alle hendelser**, eller med **Bare hendelser som oppfyller betingelsene** på monitorer, alvorlighetsgrader, labels, monitorlabels, tittel og beskrivelse, slik en AI-regel gjør.
- Dens **Maler** er malene for etteranalyse som utkastet kan følge. Uten noen følger utkastet standardoppsettet; med én, den malen; med flere, den OneUptime AI mener passer best til hendelsen. Utkastets innlegg i feeden nevner malen det fulgte.
- Dens **LLM-leverandør**, under **Flere felt**, er leverandøren OneUptime AI skriver utkastet og velger malen med. Med ingen valgt er det prosjektets standardleverandør, ellers den globale. Utkastets innlegg i feeden nevner leverandøren en regel valgte, eller den som ble brukt i stedet, og hvorfor. Se [Hvilken LLM-leverandør en regel bruker](/docs/ai/ai-sre#hvilken-llm-leverandør-en-regel-bruker).
- Den første aktiverte regelen som samsvarer med hendelsen, avgjør, regnet fra toppen av listen: dra en regel for å flytte den. En hendelse som ingen regel samsvarer med, får ikke noe utkast, og det får ingen hendelse så lenge reglene ikke kan leses.
- **Skriv utkast til etteranalyse når en hendelse er løst** er fortsatt den eneste bryteren som slår av utkast. Regler avgjør bare utkastene OneUptime AI skriver på egen hånd: **Generate with AI** tilbyr alle oppsett, uansett hva reglene sier.
- Å opprette, redigere og omordne regler krever rollen Prosjekteier eller Prosjektadministrator. På OneUptime Cloud krever maler Growth-planen: under den avgjør reglene fortsatt hvilke hendelser som får et utkast, og hvert utkast følger standardoppsettet.

## Publiser den på statussiden din

En publisert etteranalyse er hendelsens avsluttende oppdatering til kundene dine: statussiden viser notatet, uthevet i hendelsens tidslinje, med vedleggene til nedlasting. Mens den er publisert, når det teamet ditt skriver, også statussiden, noen sekunder etter at skrivingen stopper opp.

:::steps
### Klikk på Rediger publisering

På kortet **Publisering**, under etteranalysen, klikker du på **Rediger publisering**. Dialogen spør om alt på én side: **Vedlegg til etteranalyse**, deretter **Publiser på statussiden**, som er slått av, så etteranalysen blir i teamet ditt.

### Slå på Publiser på statussiden

Slå på **Publiser på statussiden**. To felt til vises: **Varsle abonnenter**, som er slått på, og **Etteranalyse publisert**, som står på nå.

### Bestem hvem som får beskjed, og når den vises

Slå av **Varsle abonnenter** for å publisere uten å varsle abonnenter. Endre **Etteranalyse publisert** for å vise et annet tidspunkt ved siden av etteranalysen.

### Publiser

Klikk på **Lagre endringer**. Kortet viser nå **Etteranalyse synlig på statussiden?**, **Varsle abonnenter**, **Abonnentvarslingsstatus** og **Etteranalyse publisert**.
:::

Dette avgjør om kundene ser den og hører om den:

- **Hendelsen må vises på statussiden.** En statusside viser en etteranalyse bare på en hendelse den viser: **Synlig på statussiden** slått på, og hendelsen ikke privat.
- **Notatet må si noe.** En etteranalyse som publiseres med et tomt notat, vises ikke, og ingen får beskjed.
- **Abonnentene får beskjed én gang**, første gang statussiden viser etteranalysen. Å lagre den igjen, eller redigere den mens den er publisert, oppdaterer siden uten å varsle noen. Å ta den bort og publisere den igjen varsler dem igjen. En etteranalyse som publiseres mens hendelsen er skjult, sendes når hendelsen gjøres synlig.
- **Varsle abonnenter leses når varslingen sendes.** Å slå den på etter at etteranalysen er publisert, sender ingenting.

**Abonnentvarslingsstatus** viser om varslingen er sendt, og tilbyr **Prøv på nytt** når det mislyktes. Se [Etteranalysen](/docs/status-pages/subscribers#etteranalysen) for hvert tilfelle, og [Prøv på nytt og send på nytt](/docs/status-pages/subscribers#prøv-på-nytt-og-send-på-nytt).

**Etteranalyse publisert** er også tidspunktet da etteranalysen regnes som publisert for målingen **Tid til etteranalyse**: se [Ferdige målinger](/docs/incidents/settings#ferdige-målinger).

## Følg hvor langt hver etteranalyse har kommet

Etteranalysen for hver hendelse har en av prosjektets statuser for etteranalyse, vist under **Status** øverst på kortet **Etteranalyse**. Et nytt prosjekt har fire. En etteranalyse i **Ikke startet** eller **Utkast** mangler fortsatt; en i **Fullført** eller **Ikke nødvendig** gjør ikke det:

| Status | Hva den betyr | Mangler fortsatt |
| --- | --- | --- |
| **Ikke startet** | Ingen har skrevet denne etteranalysen ennå. | Ja |
| **Utkast** | Etteranalysen skrives. | Ja |
| **Fullført** | Etteranalysen er skrevet og ferdig. | Nei |
| **Ikke nødvendig** | Denne hendelsen trenger ingen etteranalyse. | Nei |

### Slik flytter en etteranalyse seg

OneUptime flytter en etteranalyse av seg selv på tre tidspunkter:

- Etteranalysen for en ny hendelse starter i **Ikke startet**, eller i **Utkast** når hendelsen erklæres med et notat, eller i **Fullført** når det notatet publiseres samtidig.
- Det første notatet i en etteranalyse i **Ikke startet** flytter den til **Utkast**, enten noen skriver det, bruker en mal eller OneUptime AI skriver et utkast.
- Når den publiseres på statussiden, flyttes den til **Fullført**, med mindre den allerede er ferdig.

Den flytter seg aldri tilbake: å tømme notatet, eller ta etteranalysen av statussiden, lar statusen bli der den er. En status som noen velger i samme lagring, gjelder alltid.

### Flytt den selv

Klikk på statusen, på hendelsens side **Etteranalyse** eller i raden dens i listen over etteranalyser, og velg en under **Flytt etteranalysen til**. Etteranalysen flyttes med en gang. Å flytte en etteranalyse krever rollene som skriver en, og alle som kan lese hendelsen, ser hvor langt etteranalysen har kommet.

### Lag dine egne statuser

Har prosessen din et eget trinn, for eksempel en gjennomgang, legger du til en status for det. Åpne **Hendelser → Innstillinger → Maler og notater → Statuser for etteranalyse**, klikk på **Opprett Status for etteranalyse**, og gi den et navn, for eksempel **Til gjennomgang**, en farge og en beskrivelse. En ny status havner rett over **Fullført**; dra en status for å endre plasseringen. På OneUptime Cloud krever det planen **Growth** eller høyere å legge til eller endre en status.

Hvor en status står, avgjør hva den teller som, vist under **Teller som**: over **Utkast** som **Ikke startet**, fra **Utkast** og nedover som **Pågår**, fra **Fullført** og nedover som **Ferdig**, og da mangler den ikke lenger. **Til gjennomgang**, mellom dem, mangler fortsatt; **Ikke nødvendig**, under **Fullført**, gjør ikke det.

**Ikke startet**, **Utkast** og **Fullført** er innebygde, fordi OneUptime flytter etteranalyser til dem: du kan gi dem nytt navn og ny farge, men ikke slette eller arkivere dem, og de beholder rekkefølgen. Arkiver en status du ikke bruker lenger, fra menyen **⋯** i raden: ingen kan flytte en etteranalyse dit igjen, etteranalysene i den blir der til noen flytter dem, og listen filtrerer fortsatt etter den. **Arkiverte etteranalysestatuser**, slått sammen under tabellen, viser dem, med **Fjern fra arkivet** for å hente en tilbake. Å opprette, redigere og slette statuser krever rollen Prosjekteier, Prosjektadministrator eller Hendelsesadministrator, eller en egendefinert rolle med den tilsvarende tillatelsen for statuser for etteranalyse.

## Se alle etteranalyser

**Hendelser → Etteranalyser** viser etteranalysen for hver hendelse i prosjektet, den nyeste først, med kolonnene **Hendelse**, **Tittel**, **Status for etteranalyse**, **Alvorlighetsgrad**, **Eiere** og **Erklært**. **Vis** i en rad åpner hendelsens side **Etteranalyse**.

Over listen teller en flis per status etteranalysene i den. Klikk på en flis for å vise bare dem, og klikk igjen for å vise alle.

Filtrer listen med brikkene over den: **Eier**, en person eller et team; **Alvorlighetsgrad**; **Status for etteranalyse**; **Hendelsesstatus**; **Etiketter**; og **Berørte ressurser**. For å se hvilke etteranalyser et team fortsatt skylder for de alvorligste hendelsene dine, velger du teamet under **Eier**, alvorlighetsgraden under **Alvorlighetsgrad**, og **Ikke startet** og **Utkast** under **Status for etteranalyse**. Filtrene står i adressen til siden, så du kan lagre listen som bokmerke eller dele den.

For å endre mange samtidig velger du dem og åpner **Massehandlinger**: **Endre status for etteranalyse** flytter alle til én status, for eksempel **Ikke nødvendig** for hendelser som ikke trenger en, og **Legg til eier** og **Fjern eier** endrer hvem som eier dem.

## Følg opp handlingspunkter

Handlingspunktene i en etteranalyse er det teamet ditt skal gjøre for at hendelsen ikke skal skje igjen. Hvert av dem er en post på hendelsen, med en eier, en prioritet, en frist og en status, så ingen av dem blir stående som en linje i notatet som ingen følger opp. Kortet **Handlingspunkter** ligger under kortet **Etteranalyse** på hendelsens side **Etteranalyse**.

- For å legge til et skriver du det på linjen under listen og klikker på **Legg til handlingspunkt**.
- For å gi et en eier velger du **Tildel til meg** eller **Tildel til en annen** i menyen **⋯** for punktet.
- For å gi et en frist velger du **Rediger handlingspunkt** i menyen **⋯** for punktet og setter **Frist**. Et åpent handlingspunkt som har passert fristen, viser med rødt at det er forsinket.
- For å vise hvilke som er viktigst, setter du **Prioritet** i den samme dialogboksen: **Høy**, **Middels** eller **Lav**. Den er valgfri.
- For å vise hvor arbeidet følges opp, for eksempel i en sak i Jira eller ServiceNow, skriver du adressen i **Lenke**, i den samme dialogboksen. Handlingspunktet viser den da som en lenke som åpnes i en ny fane. [En arbeidsflyt kan fylle den ut](#hold-jira-eller-servicenow-oppdatert).
- For å lukke et huker du av for det når det er gjort. **Merk som «Utføres ikke»** i menyen **⋯** for punktet lukker det når teamet bestemmer seg for ikke å gjøre det, og **Gjenåpne** åpner det igjen. Hvert punkt viser hvem som lukket det og når.

Kortet viser hvor mange som er gjort, uten å regne med dem som er merket **Utføres ikke**. Når et handlingspunkt legges til, lukkes eller overlates til noen andre, registreres det i hendelsens feed.

### Følg opp handlingspunktene i notatet ditt

Utkastet fra OneUptime AI og alle maler for etteranalyse slutter med en del for handlingspunkter: en sjekkliste, eller en tabell med kolonnene `Owner`, `Priority` og `Due Date`. Når notatet har en slik del, viser kortet punktene som hendelsen ikke følger opp ennå, med en knapp som legger dem alle til. Hvert av dem blir et handlingspunkt:

- et avkrysset punkt blir et handlingspunkt som er gjort;
- en frist som notatet skriver som en dato, for eksempel 2026-11-20, blir fristen, i tidssonen din;
- en prioritet `High`, `Medium` eller `Low` blir prioriteten, og den første lenken i punktet blir lenken;
- et punkt med samme tittel som et handlingspunkt som allerede følges opp, utelates, så det legger ikke til noe å gjøre det på nytt.

Overskriften på delen kan være `Action Items`, `Follow-ups`, `Next Steps` eller `How We Prevent It`, eller de samme ordene på et annet av dashbordets språk.

### Gjør et handlingspunkt om til en pull-forespørsel, en test eller en monitor

Fra menyen **⋯** kan hvert åpent handlingspunkt bli til det det ber om:

| Handling | Hva som skjer |
| --- | --- |
| **Åpne pull-forespørsel med AI** | OneUptime AI gjør endringen i et kodelager du velger, og åpner en pull-forespørsel til gjennomgang. Hendelsen og etteranalysen følger med forespørselen. |
| **Skriv en test med AI** | OneUptime AI skriver en test som ville ha fanget hendelsen, i kodelagerets eget testrammeverk, og åpner en pull-forespørsel med den. |
| **Opprett monitor** | **Opprett monitor** åpnes med navnet på handlingspunktet. Når monitoren er opprettet, nevner handlingspunktet den og er ferdig. |

Handlingspunktet viser deretter hva det ble til: hvor langt oppgaven har kommet, for eksempel **Oppgave pågår** eller **Pull-forespørsel åpen**, med lenke til oppgaven i [Kode](/docs/ai/ai-agent), og pull-forespørselen; eller monitoren. Når pull-forespørselen slås sammen, er handlingspunktet ferdig av seg selv, og hendelsens feed sier det.

De to KI-handlingene krever at KI er slått på for prosjektet, og et kodelager OneUptime AI kan jobbe i. Er ingen koblet til, tilbyr menyen **Koble til et kodelager** i stedet. En forespørsel krever det samme som en forespørsel i Kode, pluss tillatelse til å redigere handlingspunktet.

For en privat hendelse leses oppgaven og pull-forespørselen bare av dem som får lese hendelsen. Forespørselen nevner hendelsen bare med nummeret og ber OneUptime AI holde den utenfor pull-forespørselen, som alle med tilgang til kodelageret leser.

### Se alle handlingspunkter

**Hendelser → Handlingspunkter** viser handlingspunktene fra alle etteranalyser i prosjektet, med den nærmeste fristen først, hver med hendelse, eier, prioritet, frist, status og lenke. Klikk på kolonnen **Prioritet** for å få de viktigste øverst. Filtrer listen etter **Status**, **Eier**, **Prioritet** og **Frist**, og **Vis** i en rad åpner hendelsens side **Etteranalyse**.

Å lese handlingspunkter krever det samme som å lese hendelsen. Å legge dem til, endre dem og slette dem krever rollen Prosjekteier, Prosjektadministrator, Prosjektmedlem, Hendelsesadministrator eller Hendelsesmedlem, eller en egendefinert rolle med den tilsvarende tillatelsen for handlingspunkter i etteranalyser. Handlingspunktene til en privat hendelse er, som hendelsen selv, bare synlige for brukerne som eier den, medlemmene av teamene som eier den, Prosjektadministratorer og Prosjekteiere.

### Hold Jira eller ServiceNow oppdatert

Følger teamet ditt opp arbeidet i et annet verktøy, oppretter en [arbeidsflyt](/docs/workflows/index) en sak der for hvert handlingspunkt og setter inn adressen til saken som **Lenke**. OneUptime har ingen innebygd synkronisering: Ingenting forlater det med mindre en arbeidsflyt du slår på, sender det.

For Jira starter du fra to maler, under **Jira** i dialogboksen **Opprett en arbeidsflyt**:

- **Create a Jira issue when a postmortem action item is added** oppretter en sak for hvert nytt handlingspunkt.
- **Close the postmortem action item when its Jira issue is done** lukker handlingspunktet i OneUptime når arbeidet er ferdig i Jira.

[Maler for handlingspunkter](/docs/integrations/jira#maler-for-handlingspunkter) forteller hva hver av dem trenger.

For ServiceNow, eller et annet verktøy med et API, bygger du arbeidsflyten av tre blokker:

1. Triggeren **Ved oppretting: Handlingspunkt fra etteranalyse**. Klikk på **Legg til felt** under **Felt som sendes videre**, og velg det saken trenger, for eksempel **Beskrivelse** og **Prioritet**.
2. En **API-kall POST (JSON)**-blokk som oppretter saken, slik [ServiceNow](/docs/integrations/servicenow#opprett-posten) viser for en hendelse. Sett **Identifier** til `create-ticket`.
3. En **Oppdater Handlingspunkt fra etteranalyse (én post)**-blokk som skriver adressen til saken tilbake. Sett **Spørring** til `{"_id": "{{local.components.incident-postmortem-action-item-on-create-1.returnValues.model._id}}"}`, og **Data (JSON-objekt)** til:

   ```json
   {
     "link": "https://your-instance.service-now.com/incident.do?sys_id={{local.components.create-ticket.returnValues.response-body.result.sys_id}}"
   }
   ```

For å lukke handlingspunktet fra det andre verktøyet lar du det kalle en annen arbeidsflyt med en **Webhook**-trigger, som finner handlingspunktet på `link`, slik den andre Jira-malen gjør.

Ingen arbeidsflyt starter for handlingspunktene til en privat hendelse, så de blir i OneUptime.

## Etteranalyser for episoder

En hendelsesepisode har også en side **Etteranalyse**, under **Undersøkelse**: én gjennomgang for alle hendelsene i episoden. Klikk på **Rediger evaluering** for å skrive den, og på **Lagre endringer** for å lagre den: en episodes etteranalyse skrives i en dialog, ikke sammen, og har verken kommentarer eller versjonshistorikk. **Bruk mal** og **Generate with AI**, på kortet, åpner den dialogen med etteranalysen utfylt, så du kan lese og endre den før du lagrer, og KI leser episoden og medlemshendelsene.

En episodes etteranalyse er bare notatet: den har ingen vedlegg, og ingen statusside viser den. OneUptime AI skriver ikke et utkast av seg selv når en episode løses. Å generere en krever rollen Prosjekteier, Prosjektadministrator, Prosjektmedlem, Hendelsesadministrator eller Hendelsesmedlem, eller en egendefinert rolle med tillatelsen Edit Incident Episode. Den har heller ingen status, og listen over etteranalyser utelater den.

Varsler og vedlikeholdshendelser har ingen etteranalyse.

## Via API-et

En etteranalyse er et sett felt på hendelsen, som leses og skrives via `/api/incident` som resten av hendelsen:

| Felt | Hva det er |
| --- | --- |
| `postmortemNote` | Det etteranalysen sier, i Markdown, slik teamet ditt sist skrev den. |
| `showPostmortemOnStatusPage` | Om etteranalysen er publisert på statussidene dine. Starter som `false`. |
| `notifySubscribersOnPostmortemPublished` | Om abonnenter får beskjed når den publiseres. Starter som `true`. |
| `postmortemPostedAt` | Tidspunktet statussiden viser ved siden av den. |
| `postmortemStatusId` | Etteranalysens status: en av prosjektets statuser, under `/api/incident-postmortem-status`. |

En `postmortemNote` som skrives via API-et, flettes inn i etteranalysen teamet ditt skriver: alle åpne editorer viser den med en gang, og endringer som ennå ikke er i notatet, beholdes. Hendelsens feed registrerer den med en gang.

Å skrive `showPostmortemOnStatusPage` som `true` over en skrevet `postmortemNote` publiserer etteranalysen, slik **Rediger publisering** gjør. Det flytter også etteranalysen til **Fullført**, med mindre samme skriving setter `postmortemStatusId`.

Kommentarene til en etteranalyse er egne poster, under `/api/incident-postmortem-comment`: hver med sin `incidentId`, sin `note`, `threadId` for kommentaren den svarer på, `quotedText` den ble lagt igjen på, `mentionedUserIds` den varsler og, på kommentaren som starter en tråd, `isResolved`. Versjonene ligger under `/api/incident-postmortem-version`: hver med sin `incidentId`, `markdown`, `name` og `kind` (`Saved`, `EditingSession` eller `BeforeReplace`). En versjon du oppretter, tar vare på etteranalysen slik den lyder i det øyeblikket, uansett hvilken `markdown` du sender.

Handlingspunktene i en etteranalyse er egne poster, under `/api/incident-postmortem-action-item`: hver med `incidentId`, `title`, `description`, `ownerUserId`, `priority` (`High`, `Medium` eller `Low`), `dueDate`, `link` (en `http`- eller `https`-adresse) og `status` (`Open`, `Done` eller `WontDo`). Arbeidsflyter kan starte når et opprettes, endres eller slettes. En arbeidsflyt kan også fylle ut disse feltene selv.

## Feilsøking

:::details Etteranalysen viser Offline eller Ikke lagret
**Offline** betyr at siden har mistet forbindelsen til OneUptime. Fortsett å skrive: endringene dine blir på siden og sendes så snart forbindelsen er tilbake, og da står det **Lagret** igjen. **Ikke lagret** betyr at OneUptime ikke tok vare på de siste endringene dine: du kan ikke lenger endre etteranalysen, eller den er for stor til å tas vare på, og verktøytipset sier hvilket. Kopier det du skrev, med **Kopier som Markdown**, før du forlater siden. En etteranalyse som er for stor til å tas vare på, lagres igjen så snart du fjerner noe av den.
:::

:::details Bruk mal er ikke på kortet
Prosjektet har ennå ingen mal for etteranalyse, eller rollen din kan ikke lese dem. Opprett en under **Hendelser → Innstillinger → Maler og notater → Postmortem-maler**. På OneUptime Cloud krever maler Growth-planen.
:::

:::details Generate with AI sier at KI er slått av, eller at du mangler tillatelse
Slå på KI under **Prosjektinnstillinger → KI → AI-funksjoner**. Å generere krever rollen Prosjekteier, Prosjektadministrator, Prosjektmedlem, Hendelsesadministrator eller Hendelsesmedlem, eller en egendefinert rolle med tillatelsen Edit Incident.
:::

:::details Etteranalysen vises ikke på statussiden
Sjekk tre ting: **Publiser på statussiden** er slått på, notatet er ikke tomt, og hendelsen vises på statussiden (**Synlig på statussiden** slått på, og ikke privat).
:::

:::details Abonnentene fikk ikke beskjed om etteranalysen
**Varsle abonnenter** var slått av ved publiseringen, eller hendelsen er skjult: da sendes den så snart hendelsen gjøres synlig. **Abonnentvarslingsstatus** på kortet forteller hvilken det var.
:::

:::details Det kom ikke noe KI-utkast da hendelsen ble løst
Hendelsen hadde allerede et notat, etteranalysen var allerede publisert, ingen postmortem-regel samsvarte med den, eller **Skriv utkast til etteranalyse når en hendelse er løst** er slått av. KI må være slått på for prosjektet, og prosjektet kan ikke ha nådd de daglige KI-grensene sine. Er transkripsjonen av hendelsens samtale på vei, kommer utkastet når OneUptime AI har lest den.
:::

:::details Statusen til en etteranalyse flyttet seg ikke da notatet ble skrevet
Bare en etteranalyse i **Ikke startet**, eller i en egen status over **Utkast**, flytter seg av seg selv, ved det første notatet. En som allerede pågår eller er ferdig, blir der den er, og det samme gjør en status som noen valgte i samme lagring. Flytt den selv via statusen: se [Flytt den selv](#flytt-den-selv).
:::

## Neste trinn

:::cards
- [Hendelser – Oversikt](/docs/incidents/index): Hendelsens andre sider, fra erklæring til løsning.
- [Hendelsesinnstillinger og automatisering](/docs/incidents/settings): Maler for etteranalyse og målingen av tid til etteranalyse.
- [Abonnenter og kunngjøringer](/docs/status-pages/subscribers): Alt en statusside forteller abonnentene sine.
- [AI SRE](/docs/ai/ai-sre): Hva OneUptime AI gjør av seg selv etter en hendelse.
:::
