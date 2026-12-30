# Startside og snarveier

Hjem er den første siden du ser i et prosjekt. Den viser med et blikk om noe trenger deg akkurat nå, og leder et nytt prosjekt gjennom det første oppsettet. Denne siden forklarer hva Hjem viser, hvordan du finner ethvert produkt, enhver side og handling i dashbordet, og hurtigtastene som sparer deg for turer gjennom menyene.

:::cards
- [Hva Hjem viser](#hva-hjem-viser): Om noe er galt, hva som trenger deg, hva prosjektet inneholder og alle produktene.
- [Finn frem](#finn-frem): Menyen Produkter og linjene øverst på hver side.
- [Søk](#søk-etter-en-side-en-innstilling-eller-en-handling): Finn enhver side, innstilling eller handling ved å skrive navnet.
- [Hurtigtaster](#hurtigtaster): Gå til Hjem, Monitorer eller Hendelser med to taster.
:::

## Hva Hjem viser

Åpne **Hjem** i linjen øverst, eller trykk `g` og deretter `h` hvor som helst. Hjem er oversikten over prosjektet ditt, én side uten sidemeny. Fra topp til bunn viser den:

1. Et søkefelt, med **Erklær hendelse** og **Opprett** ved siden av.
2. Én stripe som sier om noe er galt, med fem tall som teller det som trenger oppmerksomhet.
3. **Velkommen til OneUptime 👋**, en sjekkliste for et nytt prosjekt, til den er fullført, og deretter **Mer å sette opp** så lenge noe gjenstår.
4. **Krever oppmerksomhet**, hvert problem som er åpent akkurat nå, ved navn.
5. **Prosjektet ditt**, hva prosjektet består av, og **Kommende vedlikehold** når noe er planlagt.
6. **Utforsk OneUptime**, alle produktene, én kategori om gangen.

Så lenge et nytt prosjekts sjekkliste **Velkommen til OneUptime 👋** vises, er den hele Hjem: det første du ser, er hva du skal gjøre først. En åpen hendelse, eller noe annet som trenger noen, vises fortsatt over den. Skjul sjekklisten, eller fullfør den, så kommer resten av Hjem tilbake.

### Søk og opprett

Søkefeltet åpner søket, akkurat som `Mod` + `K`: skriv navnet på en side, monitor, hendelse, varsel, statusside eller vaktpolicy. Se [Søk](#søk-etter-en-side-en-innstilling-eller-en-handling). **Erklær hendelse** åpner skjemaet der du erklærer en hendelse. **Opprett** tilbyr **Opprett monitor**, **Planlegg vedlikehold** og **Opprett kunngjøring**. Hver av dem vises bare for dem som har lov til å bruke den.

### Overskriften

Stripen øverst sier med ord hvordan det står til. Det mest presserende som er åpent, avgjør, og gir stripen fargen:

| Når | Hjem sier |
| --- | --- |
| En hendelse er åpen | **Brukerne dine er berørt**, i rødt |
| Ingen hendelse er åpen, men det finnes åpne varsler, monitorer som ikke er i drift, eller SLO-er i faresonen | **Noe krever oppmerksomhet**, i gult |
| Ingenting er galt, og vedlikehold pågår | **Vedlikehold pågår** |
| Monitorer kjører, og ingenting er åpent | **Alle systemer er i drift** |
| Prosjektet har ingen monitorer ennå | **Ingenting overvåkes ennå** |

Ved siden av sier Hjem når den sist leste prosjektet, og **Oppdater** leser det på nytt. Hjem følger også med på det den teller, etter hvert som det endrer seg: når en hendelse, et varsel, en monitor, en vedlikeholdshendelse eller et SLO opprettes, endres eller slettes, tar linjen, tallene, **Krever oppmerksomhet** og **Kommende vedlikehold** det igjen uten å laste inn på nytt: i løpet av sekunder etter en endring, og høyst et halvt minutt etter så lenge endringene fortsetter å komme. Hvor mange monitorer og SLO-er prosjektet har, tar det igjen i løpet av fem minutter, og med en gang for den første. Når du kommer tilbake til en fane med Hjem etter ett minutt eller mer, oppdaterer den seg selv.

Så lenge ingenting overvåkes ennå, slutter linjen med knappen **Opprett din første monitor**, som åpner det veiledede oppsettet **Vite når nettstedet eller API-et mitt er nede**, med mindre sjekklisten under allerede tilbyr det steget. Bare de som har lov til å opprette monitorer, ser den.

### De fem tallene

Ved siden av overskriften teller hvert tall noe og åpner listen bak det i produktet den hører til. Et tall over null har farge, og en null er grå.

| Tall | Hva det teller | Åpner |
| --- | --- | --- |
| **Aktive hendelser** | Hendelser som ikke er løst | **Hendelser → Aktive hendelser** |
| **Aktive varsler** | Varsler som ikke er løst | **Varsler → Aktive varsler** |
| **Ikke-operative monitorer** | Monitorer med en status som ikke er en driftsstatus. Arkiverte monitorer, og monitorer med overvåking slått av, telles ikke. | **Monitorer → Ikke operativ** |
| **Pågående vedlikehold** | Vedlikeholdshendelser som pågår | **Planlagt vedlikehold → Pågående vedlikeholdshendelser** |
| **SLO-er i faresonen** | Påslåtte SLO-er som er i faresonen eller har brukt opp feilbudsjettet | **SLOs** |

Så lenge en SLO er i faresonen, åpner **SLO-er i faresonen** listen **SLOs** filtrert til akkurat dem. Et prosjekt uten monitorer ser **Ingen monitorer ennå**, og ett uten SLO-er ser **Ingen SLO-er ennå**: et tomt prosjekt er ikke det samme som et sunt. De to åpner da listene **Monitorer** og **SLOs**, der du oppretter en.

### Filtrer Hjem etter eier

Når flere team deler et prosjekt, begrenser brikken **Eier** over overskriften Hjem til arbeidet til personene og teamene du velger. Det er den samme brikken som på listene over hendelser, varsler, monitorer, planlagt vedlikehold og SLO-er, og den virker på samme måte: det en av dem eier, det ingen av dem eier, det ingen eier, eller det noen eier. Eierskap er direkte: et teams oppføringer er de teamet eier, ikke de bare medlemmene eier. **Meg** og **Mine team** står øverst i den, som på hver liste: velg **Mine team** for å se det som teamene du er medlem av, eier. En lenke beholder dem som de er, så den som åpner den, ser sitt eget.

Så lenge Hjem er filtrert, teller overskriften, de fem tallene, **Krever oppmerksomhet** og **Kommende vedlikehold** bare det som samsvarer, og linjen under overskriften sier det. De oppdateres fortsatt når noe endrer seg, også når noen legger til en eier på en hendelse eller et varsel, eller fjerner en. Hvert tall og **Vis alle** åpner listen sin med den samme brikken **Eier**, så listen viser det Hjem talte. Når ingenting åpent samsvarer, står det i overskriften **Ingenting åpent samsvarer med eierfilteret**. **Prosjektet ditt** og **Utforsk OneUptime** viser fortsatt hele prosjektet, det samme gjør antallet monitorer og SLO-er som skiller et tomt prosjekt fra et sunt. Sikkerhetssaker, playbook-kjøringer, dataproblemer, unntak og KI-innsikt har ingen eiere, så **Krever oppmerksomhet** utelater dem så lenge Hjem er filtrert, og **Oppsett** også. Filteret viser deg aldri mer enn du kunne se før: en privat hendelse vises fortsatt bare for dem som har lov til å se den.

Filteret lagres i sidens adresse: lagre et filtrert Hjem som bokmerke, del det, eller åpne en liste derfra og gå tilbake, og Hjem er fortsatt filtrert. Hjem husker det også for deg: det er fortsatt satt neste gang du åpner Hjem. **Tøm alt** viser hele prosjektet igjen. Brikken tilbys til dem som har lov til å se hvem som eier hendelser, varsler, monitorer, planlagt vedlikehold og SLO-er. For alle andre har Hjem ingen brikke, og en lenke til et filtrert Hjem viser hele prosjektet.

### Velkomstsjekklisten

Første gang en Prosjekteier eller Prosjektadministrator åpner Hjem i et nytt prosjekt, hilser kortet på dem med fornavn og spør **Hva vil du gjøre først?** Velg ett eller flere mål, for eksempel **Vite når nettstedet eller API-et mitt er nede**, og klikk på **Fortsett**: sjekklisten inneholder da stegene disse målene trenger. Mens du velger, sier den hvor mange steg det er, og omtrent hvor lang tid de tar. **Jeg ser meg bare rundt** tar deg i stedet rett til resten av Hjem og lar en linje stå igjen, så du kan vise sjekklisten igjen. For å svare på nytt senere klikker du på **Endre** i sjekklisten. Et prosjekt som allerede bruker monitorer, telemetri eller vakt, blir ikke spurt.

Hvert steg krysser seg selv av når tingen virker, ikke når en post finnes, og alle som setter opp prosjektet ser den samme listen, på alle enheter:

| Steg | Fullført når | Åpner |
| --- | --- | --- |
| **Importer fra verktøyet du bruker nå** | En import fra et annet verktøy er fullført. | **Importer fra et annet verktøy** |
| **Opprett din første monitor** | Den første sjekken kommer inn. | Det veiledede oppsettet **Vite når nettstedet eller API-et mitt er nede**, eller listen **Monitorer** for den som ikke kan opprette monitorer. |
| **Koble til en server eller en klynge** | De første målingene kommer inn. | Det veiledede oppsettet **Koble til servere, Kubernetes eller sky** |
| **Send de første loggene, målingene eller sporene dine** | Prosjektets første logger, målinger, spor, unntak eller profiler kommer inn. | Det veiledede oppsettet **Send logger, målinger og spor, og få deretter varsler** |
| **Sett opp en vaktpolicy** | Et testvarsel blir kvittert, et varsel når noen, eller en vaktregel eller en monitor kjører en policy som kan nå noen. | Det veiledede oppsettet **Varsle rett person når noe går ned** |
| **Publiser en statusside** | En statusside viser en monitor. | Det veiledede oppsettet **Publiser en statusside**, eller listen **Statussider** for den som ikke kan opprette statussider. |
| **Inviter teamet ditt** | Noen godtar invitasjonen din. | **Brukere** |

Steget du skal ta først, er merket med **Neste steg**. På Free-abonnementet i OneUptime Cloud, som har én person, sier **Inviter teamet ditt** at det trenger Growth-abonnementet, og åpner **Fakturering**. På en selvhostet server som ennå ikke er satt opp, ser administratorene i stedet serverens eget kort over sjekklisten, med **Fullfør oppsettet**, som åpner administrasjonsdashbordet.

Hvert steg sier omtrent hvor lang tid det tar, sjekklisten omtrent hvor mye tid som er igjen, og det neste steget har sin egen knapp **Start**.

Et steg der posten finnes, men ennå ikke virker, sier under seg hvorfor, med ordene fra **Oppsettets helse**: en statusside som ikke viser noen monitor, en monitor som ingenting sjekker, en vaktpolicy som ingenting kjører eller som ikke når noen, en invitasjon som ingen har godtatt. Steget åpner da siden som retter det, og når det er det neste, sier knappen hva som rettes, for eksempel **Legg til monitorer**.

Når **Sett opp en vaktpolicy** er krysset av, og så lenge bare e-post kan kalle deg opp, blir **Få oppkall via SMS eller telefon** stående under det: Lenken åpner det veiledede oppsettet **Varsle rett person når noe går ned**, så du kan legge til telefonen din eller mobilappen. Bare de som har lov til å opprette vaktpolicyer, ser den.

Et veiledet oppsett gjør hele jobben på én side, ett steg om gangen, og avslutter med hva det har satt opp og hva du kan gjøre etterpå. Søk etter navnet for å åpne det igjen senere.

Ved siden av stegene viser et veiledet oppsett hva det setter opp, krysset av etter hvert, og sier omtrent hvor lang tid det tar.

Under stegene åpner en linje **Slik fungerer OneUptime**: alt OneUptime gjør, og hvordan det henger sammen.

```mermaid title="Når velkomstsjekklisten vises"
flowchart TB
    open["Hjem åpnes"] --> answered{"Mål valgt<br/>eller hoppet over?"}
    answered -->|"Nei"| question["Hva vil du<br/>gjøre først?"]
    answered -->|"Ja"| hidden{"Skjult<br/>av deg?"}
    hidden -->|"Ja"| line["En linje for å<br/>vise den igjen"]
    hidden -->|"Nei"| done{"Alle steg<br/>ferdige?"}
    done -->|"Ja"| gone["Mer å sette opp,<br/>så lenge noe gjenstår"]
    done -->|"Nei"| shown["Sjekklisten med<br/>stegene som gjenstår"]
```

Sjekklisten forsvinner for alle når hvert steg er ferdig. For å skjule den tidligere klikker du på **Skjul**: den er da bare skjult for deg, på alle enheter, og en linje blir stående med **Vis den** og **Slik fungerer OneUptime**. De som er invitert til prosjektet som medlemmer, ser ikke sjekklisten. **Slik fungerer OneUptime** er fortsatt ett klikk unna, i alle prosjekter: åpne det fra **Hjelp** eller med knappen ved siden av **Utforsk OneUptime**.

Når sjekklisten er fullført, tar **Mer å sette opp** plassen dens under overskriften, som et kort blant de andre: de grunnleggende stegene målene dine ikke tok med, for eksempel en statusside og teamet ditt, hvert til det virker, med **Få oppkall via SMS eller telefon** først så lenge bare e-post kan kalle deg opp. Dens **Skjul** skjuler den for deg, uten at noen linje blir stående.

**Slik fungerer OneUptime** åpner med **Slik henger det sammen**: de fire trinnene et problem går gjennom, **Oppdag**, **Reager**, **Kommuniser** og **Forbedre**, hvert med produktene som gjør det. Deretter kommer kategoriene i menyen **Produkter**, hver med sine produkter og hva hvert av dem er til: velg en, eller gå videre med piltastene eller **Neste**. Klikk på et produkt for å åpne det. Produkter som prosjektet ditt skjuler, er utelatt.

### Krever oppmerksomhet

**Krever oppmerksomhet** viser ved navn det tallene teller: de åpne hendelsene, de åpne varslene, monitorene som ikke er i drift, SLO-ene i faresonen og vedlikeholdet som pågår, det mest presserende først. For produktene prosjektet ditt bruker, viser den også de åpne sikkerhetssakene, playbook-kjøringene som venter på godkjenning, de åpne problemene med datasikkerhet og dataobserverbarhet, de uløste unntakene og den nye KI-innsikten. Hver rad viser alvorlighetsgrad eller status, sier når en hendelse eller et varsel startet og når vedlikeholdet slutter, og åpner oppføringen. Hver type viser opptil fem, med **Vis alle** for resten, som åpner den samme listen som tallet. Når ingenting er åpent, står det **Ingenting krever oppmerksomheten din**.

Blant hendelsene og varslene kommer det ingen har bekreftet ennå, først og i fet skrift, som en ulest e-post. Så snart noen tar tak i det, blir raden dempet. Radene for hendelser, varsler, monitorer, SLO-er og vedlikehold sier også hvem som eier dem, eller **Ingen eier**. **Til deg** merker det du bør se på: du eller et av teamene dine eier det, du har en rolle i det, eller du har vakt for en vaktpolicy det varsler.

### Oppsettets helse

Når noe i prosjektets oppsett ville hindre at folk blir varslet, slutter **Krever oppmerksomhet** med **Oppsett**: hvor mange ting som bør ses på. Den åpner **Oppsettets helse**, som begynner med én linje i fargen til det alvorligste funnet: hvor mange problemer som ville hindre at folk blir varslet, hvor mange ting som er verdt å rette, eller **Ingenting å rette**. Under den viser siden hva som er satt opp feil, det verste først, under **Varsler kommer ikke frem**, **Verdt å rette** og **Forslag**: en monitor som ikke varsler noen, en vaktpolicy som ingenting kjører, en person som ikke kan varsles, SMS slått av, en vakttidsplan uten noen på vakt, en statusside som ikke viser noen monitor, et egendefinert domene der SSL-sertifikatet ikke kunne utstedes, en inntaksnøkkel som det aldri har kommet data inn med. Hvert funn sier i én setning hva som er galt, med navnene på monitorene, policyene og personene dine i fet skrift, monitorene eller policyene funnet rammer etter **Gjelder**, og rett under det knappen som åpner rettingen. To kan rettes rett der, etter at en dialog har sagt nøyaktig hva som endres: **Slå på SMS** (eller telefonanrop, WhatsApp eller Telegram) for den som kan slå det på, og **Opprett vaktregel**, som varsler vaktpolicyen du velger for en monitor som ikke varslet noen. Funnene for en monitor er bruddene som kortet **Når den går ned** nevner, og en vaktpolicy som ingenting kjører, eller et egendefinert domene som ikke åpner statussiden sin, sier det også øverst på policyens eller statussidens egen side. Hver eier som e-posten om opprettelsen ifølge kortet aldri når, er også et funn som er verdt å rette, med den samme siden for å rette det. Et prosjekts egen Twilio-konfigurasjon eller e-postserver der meldingene feiler, er et funn om at varsler ikke kommer frem, med siden når den feiler og, for Prosjekteiere og Prosjektadministratorer, hva Twilio eller e-postserveren sa under **Detaljer**: **Åpne Twilio-konfigurasjon** eller **Åpne egendefinerte SMTP-konfigurasjoner** åpner tabellen. En Slack- eller Microsoft Teams-tilkobling som avviser innleggene fra OneUptime, for eksempel en app som er avinstallert fra Slack, er et funn om at varsler ikke kommer frem, og en varslingsregel der kanalen avviser innleggene, for eksempel en arkivert kanal, er verdt å rette: Hvert av dem sier siden når og, for den som kan lese tilkoblingen eller regelen, hva Slack eller Microsoft Teams sa under **Detaljer**. **Koble til på nytt** åpner arbeidsområdets side, og **Åpne varslingsregler** prosjektets varslingsregler. En vert, Kubernetes-klynge eller Docker-vert som rapporterer til OneUptime uten at noen monitor varsler om den, er et eget forslag: **Legg til monitorer** åpner dens **Anbefalinger**, der de anbefalte monitorene opprettes for den, eller for alle av samme slag på én gang. Et funn som teamet ditt lar være med vilje, kan skjules med en begrunnelse, for alle, og gjenopprettes fra **Avvist**. Søk finner siden som **Oppsettets helse**, og Spør AI svarer på «er oppsettet mitt i orden?» ut fra den.

### Prosjektet ditt

**Prosjektet ditt** teller prosjektets **Monitorer**, **Statussider**, **Vaktpolicyer**, **SLOs**, **Tjenester**, **Dashbord** og **Arbeidsflyter**, uten de arkiverte. Hver rad åpner listen sin. En type som prosjektet ikke har noen av, viser **Konfigurer** i stedet for et tall.

**Kommende vedlikehold** viser de neste tre planlagte vedlikeholdsvinduene, det tidligste først. Den utelates når ingenting er planlagt.

### Utforsk OneUptime

**Utforsk OneUptime** viser produktene i menyen **Produkter** én kategori om gangen, og begynner med det grunnleggende. Hvert produkt sier hva det er til, og åpnes når du klikker på det. Produktene prosjektet ditt skjuler, ligger under den siste fanen, **Flere produkter**, med en merknad om at de fortsatt virker.

## Finn frem

Alt i OneUptime ligger under **Produkter** i topplinjen. Menyen viser gruppene sine som radene i én liste, og åpner alltid med den første av dem, det grunnleggende, utvidet: Monitorer, Hendelser, Varsler, Vakt, Statussider, Planlagt vedlikehold og SLOs. Hver annen gruppe (Observerbarhet, Sikkerhet, AI og kode, Ressurser, Infrastruktur, Sky, Dashbord og automatisering og Innstillinger) er slått sammen til en rad i den samme listen. Hver rad nevner produktene i gruppen og sier hvor mange det er. Klikk på en rad for å utvide eller slå den sammen, eller gå til den med piltastene og trykk **Enter**.

- **Søk finner alt.** Skriv i menyens søkefelt for å finne ethvert produkt etter navn, etter hva det gjør, eller etter et kjent ord som `k8s` eller `RUM`. Søket ser også inni de sammenslåtte gruppene.
- **Du starter der du er.** Gruppen til siden du er på, utvides av seg selv, og produktene du nylig har åpnet, står øverst.
- **Valgene dine blir værende.** Menyen husker i nettleseren din hvilke av de andre gruppene du har utvidet eller slått sammen. Det grunnleggende er utvidet igjen hver gang du åpner menyen, selv om du slo det sammen.
- **På en telefon** viser menyknappen produktene på samme måte: det grunnleggende utvidet øverst, og hver annen gruppe som én rad som åpnes med et trykk.
- **Produkter prosjektet ikke bruker.** En Prosjekteier eller Prosjektadministrator kan skjule dem under **Prosjektinnstillinger → Grunnleggende → Produkter**. Et skjult produkt flyttes til **Flere produkter**, menyens siste rad: Søk finner det fortsatt, sidene virker fortsatt, og dataene fortsetter å komme. Når ett av dem begynner å motta data, sier Hjem fra til dem som kan vise det igjen.
- **Fest.** Behold et produkt i den øverste linjen, ved siden av **Hjem** og **Produkter**: trykk på nålen på kortet i menyen, eller på **Fest** ved siden av sidetittelen. Du kan feste fem, og de følger deg til alle nettlesere. På en telefon kommer de festede produktene dine først i menyen.
- **Hva som er i bruk.** I hver gruppe unntatt det grunnleggende og innstillingene kommer produktene prosjektet ditt bruker, først, og et du ikke har satt opp ennå, sier **Ikke satt opp**. I OneUptime Cloud nevner et produkt som abonnementet ditt ikke omfatter, abonnementet som omfatter det.

### Linjene øverst

To linjer går over toppen av hver side.

| Hvor | Hva som er der |
| --- | --- |
| Øverst til venstre | Prosjektvelgeren: bytt til et annet av prosjektene dine, eller opprett et nytt. |
| Øverst til høyre | **Søk** og **Spør AI**, **På vakt** mens du har vakt, varslingsbjellen med [det som venter på deg](#hva-varslingsbjellen-teller), **Hjelp**, og bildet ditt, som åpner menyen for [kontoen](/docs/introduction/your-account) din. |
| Under dem | **Hjem** og **Produkter** til venstre, **Brukerinnstillinger** til høyre: hvordan OneUptime når deg i dette prosjektet. |

**Hjelp** starter med det som hjelper deg å lære: **Hurtigstart**, **Slik fungerer OneUptime**, **Ordliste** og denne dokumentasjonen (**Dokumentasjon**). Under dem ligger listen **Hurtigtaster** og støtte på e-post og på Slack. På et nettbrett eller i et smalt vindu er **Spør AI** utelatt for å spare plass: den finnes blant handlingene i **Søk**. På en telefon flytter **Søk** og **Hjelp** øverst i listen til menyknappen, **Hjelp** rett under **Søk**; klokken og bildet ditt blir værende.

Et ord med en prikket linje under, som **Sonder** i skjemaet for en ny monitor, forteller hva det betyr når du peker på det, tabber til det eller trykker på det. **Les mer** åpner ordet i [Ordliste](/docs/introduction/glossary).

### Hva varslingsbjellen teller

Varslingsbjellen teller hendelsene, varslene og episodene som ingen har bekreftet ennå, i alle prosjektene du hører til, og skiller dine fra alle andres.

| På klokken | Hva det betyr |
| --- | --- |
| Et rødt tall | Så mange venter på deg: Du eller et av teamene dine eier dem eller episoden de er i, du har en [hendelsesrolle](/docs/incidents/settings#hendelsesroller) på dem, eller du har vakt i en vaktpolicy de varsler. En som ingen eier, og som ikke varsler noen, venter på alle, så den er også med i tallet ditt. |
| En prikk | Ingenting venter på deg, men andre har noe å bekrefte, eller noe står åpent i et produkt du bruker. |
| Ingenting | Det er ikke mer å bekrefte. |

Trykk på klokken for å se hva som ligger bak tallet: **Venter på deg**, deretter **Venter på andre**. Hver linje åpner listen over nøyaktig det den telte, på tvers av prosjektene dine: **Aktive hendelser**, **Aktive varsler** eller listen over episodene deres. Der er **Alle**, **Ikke bekreftet**, **Venter på deg** og **Venter på andre** ett klikk fra hverandre. Det noen bekrefter, forlater klokken i løpet av sekunder og blir på listen sin til det er løst.

Klokken har også de ventende invitasjonene dine og, under **I dette prosjektet**, det som står åpent i produktene du bruker, som uløste unntak. Ingenting av dette er med i det røde tallet.

### Sider og lister

Over tittelen på hver side viser et spor som *Prosjekt › Docker › Innstillinger › Eierregler* hvor siden ligger. Hvert trinn før det siste åpner siden sin.

- **Listene holder seg oppdatert selv.** Når en hendelse, et varsel, en monitor eller en vedlikeholdshendelse opprettes, endres eller slettes hvor som helst, viser listene over hendelser, varsler, episoder, monitorer og vedlikeholdshendelser det i løpet av sekunder, uten å laste inn på nytt, og det samme gjør tallene ved siden av dem i sidemenyene. Klokkens tall, og listene **Aktive hendelser**, **Aktive varsler**, **Aktive hendelsesepisoder** og **Aktive varselepisoder**, følger alle prosjektene du er med i, ikke bare det som er åpent. Mens du er midt i noe på en liste, for eksempel med rader avkrysset eller en dialog åpen, venter den og tar igjen alt når du er ferdig.
- **På en telefon foldes filterbrikkene sammen** bak **Filter**, så listen starter høyere opp. Brikkene du har satt, blir stående synlige, med **Tøm alt**. Trykk på **Filter** for å se alle brikkene, og en gang til for å folde dem sammen igjen.
- **Listene husker filtrene dine.** Hjem og listene over hendelser, varsler, episodene deres, monitorer, vaktpolicyer, vaktplaner og policyer for innkommende anrop åpner med filtrene du sist satte på dem, egne for hvert prosjekt. Brikkene viser hva som er satt, og **Tøm alt** tømmer det også til neste gang. En lenke som setter egne filtre, viser dem og lar dine være som de var. De lagres i denne nettleseren til du logger ut. Et søk huskes ikke.
- **Meg** og **Mine team** står øverst i filteret **Eier** på hver liste med eiere, som hendelser, varsler, monitorer og vaktpolicyer: **Meg** finner det du eier, og **Mine team** det som teamene du er medlem av, eier. En lenke eller en lagret visning beholder dem som de er, så den som åpner den, ser sitt eget, og **Mine team** følger deg når du blir med i og forlater team. Så lenge du ikke er med i noe team, tilbys ikke **Mine team**.
- **Kolonner**, i menyen **⋯** på en liste, velger hvilke kolonner listen viser og i hvilken rekkefølge, og husker dem for deg i denne nettleseren. En Prosjekteier eller en Prosjektadministrator kan også krysse av for **Vis disse kolonnene for alle i dette prosjektet** der: alle som ikke har valgt egne kolonner for listen, ser disse, og **Tilbakestill til prosjektets standard** setter dine egne tilbake til dem.
- **Kompakte rader**, i samme meny, gjør radene i alle lister lavere, så en lang liste viser omtrent en femtedel flere av dem. Valget huskes i denne nettleseren.
- **Opprettet av** og **Opprettet** sier hvem som opprettet hver oppføring i en liste, og når. De er to kolonner til under **Kolonner**, slått av til du slår dem på, i hver liste over ting folk oppretter, som monitorer, statussider og arbeidsflyter. **Opprettet av** nevner personen, API-nøkkelen eller arbeidsflyten, eller **OneUptime** for det OneUptime selv har lagt til. En liste med knappen **Filter** kan også filtreres på **Opprettet av**, selv på en som har forlatt prosjektet.
- **På en telefon, eller i et kort som er for smalt for radene sine, vises en liste som kort, ett per rad.** Båndet over dem sier hvilken rekkefølge de står i, for eksempel **Sortert etter Navn**: trykk på det for å velge kolonnen det sorteres etter, og **Stigende** eller **Synkende**.
- **Sidene til en hendelse begynner med nummeret.** Overskriften, trinnet i sporet og nettleserfanen viser `INC-42 Checkout is down`, og det samme gjør dialogene som nevner den, så hendelser med samme tittel kan skilles fra hverandre. Varsler, vedlikeholdshendelser og episoder gjør det samme.

## Søk etter en side, en innstilling eller en handling

Trykk **Cmd+K** (Mac) eller **Ctrl+K** (Windows og Linux), eller klikk på søkeikonet i topplinjen, og begynn å skrive. Søket finner:

- **Hver side i menyene**, under navnet menyen gir den: API-nøkler, Slett prosjekt, Vaktplaner, Hendelsesalvor, dine egne Varslingsmetoder. Hvert resultat sier hvor det ligger, for eksempel *Prosjektinnstillinger › Avansert*, slik at sider med samme navn (Egendefinerte felt under Hendelser, Varsler og Monitorer) er lette å skille fra hverandre.
- **Innstillingene på en side**, under navnet kortet eller bryteren deres viser: *Krev SSO for å logge på* finner SSO, og *Egendefinerte SMTP-konfigurasjoner* finner Varslingskanaler. Skriv navnet på engelsk eller på ditt eget språk.
- **Handlinger**, etter hva du vil gjøre: Erklær hendelse, Opprett monitor eller Delete Project, som åpner Faresone. Opprett statusside, Opprett vaktpolicy, Opprett vaktplan, Opprett dashbord, Opprett arbeidsflyt og Inviter bruker åpner skjemaet på listen sin. En handling som endrer noe, tilbys bare dem som har lov til å utføre den.
- **Monitorene, hendelsene, varslene, statussidene og vaktpolicyene dine**, etter navn, og hendelser og varsler også etter nummer, for eksempel `INC-42`. Hvert resultat for en hendelse eller et varsel begynner med nummeret, så to med samme tittel kan skilles fra hverandre.
- **Personene i prosjektet ditt**, etter navn eller e-post, under Brukere: hver åpner siden til den personen. Du finner de personene som siden Brukere viser deg.
- **En posts egne sider**: på en statusside åpner *sso* siden Enkel pålogging for den. Alle andre steder legger du til postens navn eller typen: *status page sso*, eller *acme subscribers* for abonnentene på en statusside som heter Acme. Bare poster du kan se, blir tilbudt, og en side som har fått nytt navn, finnes fortsatt under det gamle, for eksempel *advanced settings*.
- **Dokumentasjonen**, i en gruppe *Dokumentasjon* under alt annet: sidene og avsnittene der ordene passer til det du skriver, på ditt språk, også med en skrivefeil. Hver åpnes i en ny fane, så du beholder plassen din.

Søket leser det du skriver slik du mener det:

- Store og små bokstaver, aksenter, mellomrom og bindestreker spiller ingen rolle: *on-call*, *on call* og *oncall* finner de samme sidene, og ordene kan stå i hvilken som helst rekkefølge.
- Det kjenner andre ord for mange sider, på engelsk: *pager* eller *escalation* for Vaktpolicyer, *rota* for Vaktplaner, *2fa* for tofaktorautentisering, *remove project* for Slett prosjekt.
- Legg til produktets navn for å snevre inn et søk: *incident custom fields* finner siden Egendefinerte felt under Hendelser.
- En liten skrivefeil, som *incidnet*, finner likevel det du mente når ingenting treffer slik det er skrevet.

Med tomt søkefelt viser søket sidene du nylig har åpnet, handlingene og produktene.

## Hurtigtaster

Trykk `?` hvor som helst i dashbordet for å se alle hurtigtastene, eller åpne **Hjelp** og velg **Hurtigtaster**. På en Mac er `Mod` Command-tasten; på Windows og Linux er det Ctrl.

| Taster | Hva de gjør |
| --- | --- |
| `Mod` + `K` | Åpne kommandopaletten: søk etter enhver side, innstilling eller handling. |
| `Mod` + `I` | Spør AI om det du ser på. |
| `/` | Søk i listen på denne siden. |
| `?` | Vis hurtigtastene. |
| `Esc` | Lukk en dialog eller et panel. |

### Gå til et produkt

Trykk `g` og deretter en bokstav for å gå rett til et produkt. Trykk bokstaven innen 1,5 sekunder etter `g`.

| Taster | Går til |
| --- | --- |
| `g` deretter `h` | Hjem |
| `g` deretter `m` | Monitorer |
| `g` deretter `i` | Hendelser |
| `g` deretter `a` | Varsler |
| `g` deretter `o` | Vakt |
| `g` deretter `s` | Statussider |
| `g` deretter `e` | Planlagt vedlikehold |
| `g` deretter `d` | Dashbord |
| `g` deretter `l` | Logger |
| `g` deretter `t` | Spor |
| `g` deretter `p` | Prosjektinnstillinger |

Hurtigtastene står ikke i veien for deg. `?`, `/` og `g` gjør ingenting mens du skriver i et felt, og ingenting navigerer bort mens en dialog er åpen, så et feiltrykk kan ikke koste deg et halvutfylt skjema. Alle andre produkter er ett søk unna med `Mod` + `K`.

### På en hendelse, et varsel eller en episode

Disse tastene virker på siden til en hendelse, et varsel eller en av episodene deres. De gjør det samme som knappene i toppen, og spør før de endrer noe.

| Taster | Hva de gjør |
| --- | --- |
| `a` | Bekreft. |
| `n` | Flytt til neste tilstand. |
| `r` | Løs. |
| `u` | Publiser en oppdatering. |

## Neste steg

:::cards
- [Hurtigstart](/docs/introduction/quickstart): Gå gjennom velkomstsjekklisten, steg for steg.
- [Kontoen din](/docs/introduction/your-account): Profilen din, sikkerheten rundt innloggingen, språk og tema.
- [Spør AI](/docs/ai/ask-ai): Hva Ask AI kan svare på og gjøre for deg.
- [Grunnbegreper](/docs/introduction/core-concepts): Hva monitorer, hendelser, varsler og vakt er.
:::
