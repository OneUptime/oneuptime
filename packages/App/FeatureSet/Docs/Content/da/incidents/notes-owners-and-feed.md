# Hændelsesnoter, ejere og feed

Hver hændelse samler en skriftlig optegnelse, mens du arbejder på den: opdateringer til dine kunder, arbejdsnoter til dit team og et aktivitetsfeed over alt, hvad der skete. Denne side dækker, hvordan du skriver offentlige og private noter, hvem hver af dem når, hændelsens feed og de ejere, der får besked om hver ændring.

:::cards
- [Slå en offentlig note op](#slå-en-offentlig-note-op): Fortæl kunderne, hvad du ved, på statussiden og med en notifikation.
- [Hvornår abonnenterne får besked](#hvornår-en-offentlig-note-faktisk-når-abonnenterne): De kontroller, en offentlig note passerer, og dens mærke.
- [Hændelsens feed](#hændelsens-feed): Tidslinjen over alt, hvad der skete.
- [Ejere](#ejere): Hvem der har ansvaret, og hvad de får at vide.
:::

## Sådan fungerer det

Noget af det, du skriver, er til dine kunder — opdateringen, der går ud på statussiden klokken 02:14 og siger, at du har fundet den dårlige udrulning. Resten er til dit team — stacksporet, nogen indsatte, grafen, der endelig gav mening, beslutningen om at skifte over. OneUptime holder de to målgrupper adskilt og registrerer begge på hændelsen.

```mermaid title="Hvem der læser det, du skriver på en hændelse"
flowchart TB
    subgraph write["Det, du skriver"]
        direction LR
        public["Offentlig note"]
        private["Privat note"]
    end
    public --> page["Statusside<br/>og abonnenter"]
    public --> owners["Hændelsens ejere"]
    private --> owners
    public --> feed["Hændelse Feed"]
    private --> feed
```

**Offentlige noter** offentliggøres på din statusside og kan give abonnenterne besked. **Private noter** (modellen `IncidentInternalNote`) bliver inde i dashboardet. Under begge ligger **Hændelsesfeed**, en tidslinje, der kun kan tilføjes til, og som registrerer alt, hvad der skete med hændelsen, og listen **Ejere**, der afgør, hvem der får besked.

Det hele hænger på hændelsens sidemenu: **Noter → Offentlige noter**, **Noter → Private noter** og **Team → Ejere**. Feedet ligger på hændelsens side **Oversigt**.

## Offentlige noter over for private noter

De to slags noter ligner hinanden i dashboardet og opfører sig meget forskelligt.

|                          | Offentlig note                                                      | Privat note                                                     |
| ------------------------ | ------------------------------------------------------------------- | --------------------------------------------------------------- |
| Model                    | `IncidentPublicNote`                                                | `IncidentInternalNote`                                          |
| Vises på statussider     | Ja, som en del af hændelsens tidslinje                              | Aldrig — intet i statussideappen læser dem                      |
| Tidspunkt for opslag     | `postedAt`, som du selv kan sætte                                   | Intet: stemplet og sorteret efter `createdAt`                   |
| Giver abonnenter besked  | Når **Giv abonnenter på statussiden besked** er slået til                 | Aldrig: den har slet ingen felter til abonnenter                |
| Vedhæftninger tilgængelige for | Statussidens besøgende, via en rute på statussiden            | Kun det godkendte dashboard-API                                 |
| Giver ejere besked       | Ja                                                                  | Ja                                                              |

**Hvad "privat" faktisk betyder.** Det betyder "ikke offentliggjort på statussiden" — ikke "begrænset til en mindre gruppe personer". De indbyggede roller, der kan læse en hændelse, læser begge slags noter, så alle, der kan læse hændelsen, kan som regel også læse dens private noter; i en brugerdefineret rolle er det separate tilladelser, **Read Incident Status Page Note** og **Read Incident Internal Note**. Skal du begrænse, hvem der overhovedet kan se en hændelse, så brug flaget **Privat hændelse** (`isPrivate`) på selve hændelsen, som skjuler hændelsen for alle statussider og begrænser den til de brugere, der ejer den, medlemmerne af de teams, der ejer den, og Projektadministratorer og Projektejere. En privat hændelse tager slet ingen offentlige noter: se [Private hændelser tager kun private noter](#private-hændelser-tager-kun-private-noter).

**Ejerne ser begge.** Det job, der giver ejerne besked, henter offentlige og private noter sammen. En privat note er privat for dine abonnenter, ikke for de personer, der reagerer.

| Hvis du vil…                                           | Vælg             |
| ------------------------------------------------------ | ---------------- |
| Fortælle kunderne, hvad du ved, og hvornår du ved mere | **Offentlig note** |
| Tilbagedatere en opdatering, du allerede har sendt et andet sted | **Offentlig note** |
| Registrere en hypotese, en kommando, du kørte, eller en blindgyde | **Privat note** |
| Vedhæfte et heap dump eller et skærmbillede af et internt dashboard | **Privat note** |

## Slå en offentlig note op

:::steps
### Åbn de offentlige noter

Åbn hændelsen, og vælg **Noter → Offentlige noter** i dens sidemenu. Editoren over noterne siger, hvem der læser noten, før du slår den op: **Public · Visible on your status page**, eller **Public · No status page shows this incident yet**, så længe ingen statusside viser hændelsen.

### Skriv opdateringen

Skriv noten i Markdown, eller start fra en af dine **Skabeloner** eller fra **Udkast med AI**. Tilføj filer med **Vedhæft**, hvis abonnenterne skal se dem.

### Bestem, hvem der får besked

Lad **Giv abonnenter på statussiden besked** være markeret for at give abonnenterne besked, eller fjern markeringen for at offentliggøre i stilhed. **Underretter** under det viser, hvilke statussider noten når, og **Forhåndsvisning** viser den e-mail, de får.

### Slå den op

Klik på **Slå opdatering op**, eller tryk på Ctrl+Enter (⌘+Enter på en Mac). Noten vises øverst i listen med et mærke, der følger dens notifikation.
:::

Den samme editor åbner øverst i hændelsens feed, på hændelsens side **Oversigt** (se [Hændelsens feed](#hændelsens-feed)), så en note skrives på samme måde fra begge steder.

| Element                            | Formål                                                                                                                                        |
| ---------------------------------- | --------------------------------------------------------------------------------------------------------------------------------------------- |
| Noten                              | Teksten, i Markdown. Påkrævet.                                                                                                                |
| **Skabeloner**                     | Sætter en af dine noteskabeloner ind i noten, efter det, du allerede har skrevet. Se [Noteskabeloner](#noteskabeloner).                       |
| **Udkast med AI**                  | Skriver et udkast til noten ud fra hændelsen, som du redigerer. Se [Generér en note med AI](#generér-en-note-med-ai).                       |
| **Vedhæft**                         | Filer, der deles med abonnenterne på statussiden. Valgfrit.                                                                                   |
| **Slået op nu**                     | Hvornår noten siger, den blev slået op: det øjeblik, du slår den op, medmindre du vælger et tidligere tidspunkt her, i din aktuelle tidszone. |
| **Giv abonnenter på statussiden besked** | Afkrydsningsfelt. Slået til som standard, medmindre hændelsen blev erklæret uden at give abonnenterne besked — så starter det slået fra. Slå det fra for at offentliggøre i stilhed. |

**En note, du er begyndt på, gemmes, til du slår den op.** Mens du skriver, siger editoren **Kladde gemt**: din browser gemmer notens tekst, dens tidspunkt og dit valg om abonnenter, hver for sig for hver hændelse og hver slags note. **Luk** folder editoren sammen uden at spørge, og du kan forlade siden eller lukke fanen og fortsætte, hvor du slap, fra feedet eller fra notesiden. Kladden forsvinder, når du slår den op, når du vælger **Kassér kladde**, når du logger ud, og af sig selv syv dage efter din sidste ændring. Filer tilføjet med **Vedhæft** gemmes ikke: tilføj dem igen, når siden er genindlæst.

**Stille hændelser forbliver stille.** Blev en hændelse erklæret med **Underret statussideabonnenter** slået fra (eller som en privat hændelse), har dens abonnenter aldrig fået besked om den, så en offentlig note bør ikke være det første, de hører. På sådan en hændelse starter afkrydsningsfeltet slået fra, med en linje under, der forklarer hvorfor. Du kan stadig markere det for at give abonnenterne besked om den note. Noter, der slås op uden et udtrykkeligt valg, følger samme regel: noter fra Slack og Microsoft Teams, arbejdsgange og API-anmodninger, der udelader `shouldStatusPageSubscribersBeNotifiedOnNoteCreated`. Et udtrykkeligt `true` eller `false` bevares altid. Offentlige noter på [vedligeholdelseshændelser](/docs/status-pages/subscribers#vedligeholdelseshændelser) og [hændelsesepisoder](/docs/status-pages/subscribers#hændelsesepisoder) følger en lignende regel, baseret på om begivenheden eller episoden selv gav abonnenterne besked, da den blev oprettet. En privat hændelse eller episode tager slet ingen offentlige noter.

**Se, hvem noten når.** Mens **Giv abonnenter på statussiden besked** er markeret, viser en linje **Underretter** under det de statussider, noten går til, med et "op til"-antal abonnenter pr. kanal, og de sider, der viser hændelsens monitorer, men ikke får besked, med årsagen. Får ingen besked, viser den intet, medmindre hændelsens statussideomfang er årsagen; hvorfor ingen får besked (hændelsen er skjult, ingen statusside viser den, eller de statussider, der viser den, sender intet), siger linjen under afkrydsningsfeltet. Den følger hændelsens statussideomfang, så en note på en hændelse, der er begrænset til to lokationssider, siger, at den når de to. Se [Én statusside pr. målgruppe](/docs/status-pages/one-status-page-per-audience).

**Se, hvad de får.** Ved siden af samme afkrydsningsfelt viser **Forhåndsvisning** den e-mail, abonnenterne på hver af de statussider får for den note, du skriver, og hvilken skabelon den bruger og hvorfor. Den forbliver grå, indtil noten har noget tekst. **Send test til mig** sender den e-mail til din egen kontos e-mail og til ingen andre. Se [Abonnenter og meddelelser](/docs/status-pages/subscribers#forhåndsvis-e-mailen-før-den-sendes).

> [!TIP]
> **Tidspunktet for opslaget er notens rigtige tidsstempel.** Statussider sorterer og viser offentlige noter efter `postedAt`, ikke efter hvornår du skrev dem — så hvis du bringer statussiden ajour med en opdatering, du sendte for 40 minutter siden, så vælg **Slået op nu**, og sæt, hvornår det faktisk skete. Kommer en note ind via API'et (`/api/incident-public-note`) uden et tidspunkt, stempler OneUptime det aktuelle tidspunkt.

Hver note viser, hvem der skrev den, tidspunktet for opslaget, den viste Markdown med dens vedhæftninger og, i dens hoved, hvordan det står til med dens notifikation til abonnenterne. **Søg i noter…** finder noter på det, de siger, og feedet kan læses med de nyeste eller de ældste først. Links til andre websteder og til vedhæftninger åbner i en ny fane. Linjer, der begynder med `>`, vises som et citat; start det med en linje for sig, `> [!NOTE]`, `> [!TIP]` eller `> [!WARNING]`, for i stedet at vise det som en fremhævet boks.

## Slå en privat note op

**Noter → Private noter** er bevidst enklere. Det er den samme editor, der siger **Privat · Kun dem, der kan se denne hændelse, kan læse dette**, med noten, **Skabeloner**, **Udkast med AI** og **Vedhæft** til filer, som kun dem, der kan læse noten, kan åbne. Linjen **Skriv en privat note…** øverst i hændelsens feed åbner den dér. Via API'et er private noter `/api/incident-internal-note`.

Intet tidspunkt for opslag, intet afkrydsningsfelt for abonnenter — noten stemples, når den oprettes.

Begge slags noter skrives i Markdown-editoren, som indlejrer listepunkter med **Forøg indrykning** og **Formindsk indrykning** — eller Tab og Shift+Tab — og bevarer listerne, linkene og formateringen fra det, du indsætter fra Word, Google Docs eller en anden OneUptime-side. Ctrl+Z fortryder en indrykning, og i visuel tilstand også de blokke og indsættelser, editoren satte ind, i rækkefølge med det, du skrev. En kodeblok, der kopieres fra en note, indsættes igen som en kodeblok, og et ord, der kopieres ud af en, som inline-kode. Se [Opret en hændelse](/docs/incidents/declaring-incidents#trin-1-hændelsesdetaljer).

## Private hændelser tager kun private noter

En privat hændelse er ikke på nogen statusside og giver ingen abonnenter besked (se [Hold en hændelse væk fra statussiden](/docs/incidents/states-and-severities#hold-en-hændelse-væk-fra-statussiden)), så en offentlig note på den ville ikke nå nogen af dem, den var skrevet til. OneUptime tilbyder derfor ingen:

- **Dens side med offentlige noter** siger "Denne hændelse er privat, så der kan ikke tilføjes offentlige noter til den. Brug en privat note.", hvor editoren var, med knappen **Tilføj privat note**, der åbner dens private noter. I editoren øverst i dens feed er **Offentlig** låst og siger det samme.
- **Når dens tilstand ændres**, folder dialogen en privat note ind under **Tilføj en privat note** i stedet for den offentlige og spørger ikke om abonnenter. Massehandlingen **Skift tilstand** tilføjer sin note som en privat note på hver privat hændelse, den flytter, og giver ingen besked om dem.
- **I Slack og Microsoft Teams** gemmer en 📣 eller 📢 på en besked i dens kanal beskeden som en privat note, og bekræftelsen siger hvorfor.
- **Gennem API'et, arbejdsgangs og OneUptime AI** afvises en offentlig note på den med samme sætning, og en tilstandsændring sendt med en sådan afvises i sin helhed, så tilstanden ikke ændres. En SLA-regels påmindelser om offentlige noter venter, til den er offentlig igen; dens private påmindelser slås op som sædvanligt.

Offentlige noter, der blev slået op, før hændelsen blev gjort privat, bliver. Du kan stadig læse, redigere og slette dem, men intet tilbyder at give abonnenter besked om dem. Gør hændelsen offentlig igen, og slå **Synlig på statussiden** til, så vises de igen på dens statussider, og der kan tilføjes nye offentlige noter. Hændelsesepisoder fungerer på samme måde.

## Vedhæftninger på noter

Begge slags noter tager imod vedhæftede filer via editorens knap **Vedhæft**, og begge viser en liste over vedhæftninger under notens tekst med et link **Download attachment** pr. fil.

Hvor de skiller sig ud, er, hvem der kan hente filen:

- **Vedhæftninger på offentlige noter** kan downloades af statussidens besøgende via en rute på statussiden, sammen med selve noten.
- **Vedhæftninger på private noter** kan kun nås via det godkendte dashboard-API. Der er ingen rute på statussiden til dem.

Det gør vedhæftninger til det samme valg mellem offentligt og privat som notens tekst. Et billede til tidslinjen, som kunderne ser, hører til en offentlig note; et konfigurationsdump til en privat.

Billeder følger det samme valg. Et billede, du indsætter eller trækker ind i en note, eller tilføjer med **Upload billede**, gemmes i hændelsens projekt og vises inde i noten, og hvem der kan se det, følger noten:

- **I en privat note** — eller i en offentlig note, før den er slået op — vises et billede kun for de af projektets medlemmer, der må læse noten eller en anden post, der viser billedet, logget ind på den måde, projektet kræver, og for den person, der tilføjede det. Et medlem, hvis rolle kun læser monitorer, ser det ikke, heller ikke med dets adresse. Alle andre, der åbner dets adresse, ser intet, som om der ikke var noget billede.
- **I en offentlig note** vises et billede for alle, der kan se noten: på statussiden og i de e-mails, abonnenterne får. En offentlig note vises med sin hændelse, aldrig uden: mens hændelsen er skjult for statussider eller privat, vises dens noters billeder også kun for de af projektets medlemmer, der må læse dem.

Hver upload starter privat, fra dashboardet og fra API'et. Et billede kan kun ses af alle, så længe noget, dine statussider viser, har det i sig: en offentlig note, mens dens hændelse, episode eller vedligeholdelseshændelse vises på statussider, en meddelelse fra det tidspunkt, den begynder at blive vist, hændelsens beskrivelse, mens hændelsen er **Synlig på statussiden** og ikke privat, dens postmortem, når den også er offentliggjort dér, en episodes eller en vedligeholdelseshændelses beskrivelse, mens den vises på statussider (aldrig mens episoden er privat), og statussidens egne beskrivelser af oversigt, grupper og ressourcer. Når det holder op — hændelsen skjules eller gøres privat, billedet redigeres ud, noten eller hændelsen slettes — er billedet privat igen, medmindre noget andet, dine statussider viser, stadig har det i sig. En formulars beskrivelse og takkebesked viser deres billeder for alle på samme måde, mens formularen tager imod indsendelser.

Et privat billede følger det, medlemmet må læse, uanset hvor det vises: i en note, en beskrivelse, en skabelon, et brugerdefineret felt eller en monitors hændelsesindstillinger ser et medlem det, når medlemmet må læse en af de poster, der viser det. Et billede, som ingen post viser længere — fjernet fra teksten, eller dets note eller hændelse slettet — vises kun for den person, der tilføjede det, så at fjerne et billede er måden at trække det tilbage på. Den person, der tilføjede et billede, ser det altid, så det bliver ved med at blive vist, mens personen skriver, før noten er gemt.

At læse en note via API'et, Terraform eller en arbejdsgang viser kun de vedhæftninger, læseren må åbne: filer fra notens projekt og offentlige filer. En vedhæftning, som en note nævner fra et andet projekt, udelades af listen, som om noten ikke havde den.

## Generér en note med AI

Editoren har en knap **Udkast med AI** på begge notesider og øverst i feedet. Den sender hændelsen til dit projekts [LLM-udbyder](/docs/ai/llm-provider) og sætter den genererede Markdown ind i noten, hvor du redigerer den, før du slår den op — intet offentliggøres automatisk.

| Dialog                             | Hvad den skriver                                                     | Skabeloner                                                        |
| ---------------------------------- | -------------------------------------------------------------------- | ----------------------------------------------------------------- |
| **Lav offentlig note med AI**   | En note til kunderne ud fra en analyse af hændelsens data.           | **Status Update**, **Resolution Notice**, **Maintenance Update**  |
| **Lav privat note med AI**  | En intern teknisk note.                                              | **Investigation Update**, **Technical Analysis**, **Shift Handoff** |

Bag knappen sender dashboardet en anmodning til `/incident/generate-note-from-ai/{incidentId}` med den valgte skabelon og en notetype `public` eller `internal`.

Det, der sendes, er hændelsens tekst. Et billede eller en fil, der er indlejret i den — et skærmbillede indsat i beskrivelsen for eksempel — erstattes af en kort note som `[image omitted: PNG, 340 KB]`, og hvert tekstfelt afkortes til 16.000 tegn, så én stor indsættelse aldrig fortrænger resten. Selve hændelsen beholder sine billeder.

## Noteskabeloner

Skriver dit team de samme tre opdateringer ved hvert udfald, så gem dem én gang. Editorens menu **Skabeloner** viser dem, på begge notesider og øverst i feedet, og vælger du en, sættes den ind i noten.

Skabeloner deles mellem offentlige og private noter: én liste over skabeloner tjener begge, og den samme skabelon kan indsættes i begge slags noter.

Pladsholdere i en skabelon — `{{incident.title}}`, `{{incident.state}}`, `{{incident.customFields.impact}}` og de andre, der er nævnt under [Noteskabeloner](/docs/incidents/settings#noteskabeloner) — udfyldes med hændelsens aktuelle værdier, når du vælger den, både på notesiderne og i dialogerne **Bekræft** og **Løs**. Det, du allerede havde skrevet, ændres aldrig, og en pladsholder uden værdi bliver stående, som den er skrevet.

> [!IMPORTANT]
> Læs den udfyldte note, før du slår en offentlig op: `{{incident.affectedStatusPages}}` nævner hver statusside, hændelsen når, og abonnenterne på dem alle læser den.

Du administrerer dem under **Hændelser → Indstillinger → Skabeloner og noter → Noteskabeloner** — kortet hedder **Skabeloner til offentlige eller private noter for hændelser**, og dets formular er én side: **Skabelonnavn** og **Skabelonbeskrivelse**, begge påkrævet, og derefter teksten. Før du har nogen, siger menuen **Skabeloner** det og linker dertil.

## Slå noter op fra Slack eller Microsoft Teams

Har du forbundet et arbejdsområde, behøver de, der reagerer, aldrig at forlade kanalen. Både Slack og Microsoft Teams har en handling til at tilføje en note, der åbner en dialog med en rullemenu **Note Type** — **Public Note** (slået op på statussiden) eller **Private Note** (kun dem, der kan se hændelsen, kan læse den) — og et tekstfelt **Note**, og som skriver resultatet direkte på hændelsen. På en privat hændelse spørger den ikke om **Note Type** og tilføjer en privat note: se [Private hændelser tager kun private noter](#private-hændelser-tager-kun-private-noter).

Tre detaljer, der er værd at kende:

- **Beskyttelse mod dubletter** — hver note registrerer den Slack-besked, den kom fra (`postedFromSlackMessageId`, i formatet `channel_id:message_ts`), så flere personer, der reagerer på den samme besked, giver én note, ikke fem.
- **Noter vender tilbage** — at slå begge slags noter op sender også en besked ind i den forbundne hændelseskanal, fordi notens feedpost oprettes med notifikation til arbejdsområdet slået til. En offentlig note, der venter på godkendelse, sendes derind, når den er offentliggjort: se [Godkendelse af offentlige noter](#godkendelse-af-offentlige-noter).
- **Slået op som den, der bad om det** — en note fra dialogen eller fra en reaktion slås op med den persons OneUptime-tilladelser, så det kræver vedkommendes tilladelse til at slå den slags note op på hændelsen. Afvises den, får vedkommende at vide hvorfor — i en direkte besked i Slack og i samtalen i Microsoft Teams (i beskedens tråd, ved en reaktion) — og intet slås op.

## Hvornår en offentlig note faktisk når abonnenterne

At oprette en offentlig note med **Underret statussideabonnenter** slået til garanterer ikke i sig selv, at en e-mail går ud. Noten skal igennem en kæde af kontroller, og hver fejl registrerer en bestemt årsag i stedet for at give en fejl:

```mermaid title="De kontroller, en offentlig note passerer, før abonnenterne hører om den"
flowchart TB
    note["Offentlig note slået op"] --> box{"Notifikationsfelt slået til?"}
    box -->|Nej| skipped["Abonnenter ikke underrettet"]
    box -->|Ja| incident{"Hændelse på statussider?"}
    incident -->|Nej| skipped
    incident -->|Ja| pages{"Side inden for omfanget?"}
    pages -->|Nej| skipped
    pages -->|Ja| prefs{"Abonnent tilmeldt?"}
    prefs -->|Ja| sent["Besked sendt"]
```

1. **Underret statussideabonnenter** skal være slået til. Er det ikke, stemples noten som sprunget over i det øjeblik, den oprettes. Det starter slået fra på hændelser, der blev erklæret uden at give abonnenterne besked.
2. Noten skal høre til en hændelse, der stadig findes.
3. Hændelsen skal have mindst én monitor knyttet til sig — uden monitorer er der ingen ressource på en statusside at sende noten til.
4. Hændelsens flag **Synlig på statussiden** (`isVisibleOnStatusPage`) skal være sandt, og hændelsen må ikke være privat (`isPrivate`). En privat hændelse er skjult for alle statussider, uanset hvad flaget siger — se [Hold en hændelse væk fra statussiden](/docs/incidents/states-and-severities#hold-en-hændelse-væk-fra-statussiden).
5. Hver statusside, hændelsen når, skal have **Vis hændelser** (`showIncidentsOnStatusPage`) slået til. De sider, den når, er dem, der viser dens monitorer, indsnævret til de sider, hændelsen er begrænset til, hvis der er nogen. En hændelse, der ikke er begrænset til nogen side, springer de sider over, der kun viser hændelser, der er begrænset til dem. Se [Én statusside pr. målgruppe](/docs/status-pages/one-status-page-per-audience).
6. Hver abonnent skal komme igennem sine egne præferencer — ikke afmeldt, og tilmeldt denne ressource og hændelsestypen `Incident`, hvor siden lader abonnenterne vælge.

> [!NOTE]
> **Notifikationer er ikke øjeblikkelige.** Det job, der sender dem, kører én gang i minuttet, så regn med op til omkring et minut mellem gemning af noten og afsendelse af mailen. Det er det, **Giver snart abonnenter besked** betyder på en note, og **Sending Soon** på hændelsens egne notifikationer.

En offentlig notes hoved følger hele rejsen med et mærke. Klik på det for notifikationens statusbesked, som siger, hvad der skete:

| Mærke                          | Hvad det betyder                                                                                                                                  |
| ------------------------------ | ------------------------------------------------------------------------------------------------------------------------------------------------- |
| **Abonnenter har ikke fået besked**   | Intet blev sendt: noten blev slået op med **Underret statussideabonnenter** umarkeret, eller en af portene ovenfor lukkede. Årsagen er registreret. |
| **Giver snart abonnenter besked** | I kø og venter på næste kørsel af afsendelsesjobbet.                                                                                              |
| **Giver abonnenter besked**      | Jobbet arbejder sig gennem listen over abonnenter.                                                                                                |
| **Abonnenter har fået besked**       | Hver abonnents besked blev sendt. Statusbeskeden viser pr. statusside, hvor mange der gik ud på hver kanal.                                       |
| **Notifikation mislykkedes**        | Ikke alle abonnenter fik den sendt, eller jobbet stoppede med en fejl. Statusbeskeden siger hvilken.                                              |

**Sendt betyder sendt.** Jobbet venter på hver besked: en e-mail eller en SMS tæller som sendt, når mailserveren eller SMS-udbyderen har taget imod den, og en besked til Slack, Microsoft Teams eller en webhook, når den anden ende har svaret. En besked, der afvises, giver en fejl eller ikke får svar inden for 4 minutter, tæller som fejlet, og én fejl sætter mærket til **Notifikation mislykkedes**; de andre abonnenter får den stadig sendt. Statusbeskeden lyder så for eksempel `Not every subscriber was sent this notification: 2 of 61 messages failed. Site 03: 41 email sent. Site 07: 16 email, 2 SMS sent; 2 email failed.` "Sendt" er så langt, OneUptime kan se: en mailserver kan stadig afvise en e-mail senere.

:::details Store sider og lange afsendelser
En statussides abonnenter gennemgås, indtil alle er nået, og 20 beskeder er undervejs på én gang. Mærket bliver stående på **Giver abonnenter besked** indtil da, og et klik på det viser, hvor mange beskeder der er sendt indtil nu. En afsendelse, hvis server genstarter eller holder op med at svare undervejs, fortsætter af sig selv med de abonnenter, der ikke har fået den endnu. Se [Abonnenter og meddelelser](/docs/status-pages/subscribers#tjek-hvad-der-blev-sendt).
:::

### Send en notes notifikation igen

Klik på en notes notifikationsmærke for at se, hvad der skete. En note, hvis notifikation fejlede, tilbyder **Prøv meddelelse igen**, og en, hvis notifikation gik ud, tilbyder **Send meddelelse igen**. Begge spørger først: bekræftelsen viser de statussider, noten ville nå nu, med et "op til"-antal pr. kanal, eller siger, at den ikke ville nå nogen, og siger, hvad der sker. Begge sætter noten tilbage til ventende, så næste kørsel tager den. **Send meddelelse igen** sender den til hver statusside, hændelsen når nu, også til de abonnenter, der allerede har fået den. **Prøv meddelelse igen** sender den kun til de abonnenter, der ikke har fået den endnu, medmindre du sætter flueben i **Send den igen til alle abonnenter, også dem, der allerede har fået den**. Har du ændret de sider, hændelsen er begrænset til, siden noten blev slået op, går den til de sider, den er begrænset til nu. En note, der blev slået op med **Underret statussideabonnenter** umarkeret, tilbyder ingen af dem, fordi den aldrig var ment til at blive sendt, og ingen af dem tilbydes, mens en notifikation stadig står i kø eller er ved at blive sendt. Offentlige noter på vedligeholdelseshændelser og hændelsesepisoder beholder kun **Prøv meddelelse igen** efter en fejl.

At sende en notes notifikation igen fortæller hver abonnent, hvad noten siger, ligesom opslaget gjorde, så det kræver tilladelsen til at slå offentlige noter op, der giver abonnenterne besked, samt tilladelsen til at redigere offentlige noter. Via API'et er det den samme opdatering, dashboardet laver, og som sætter `subscriberNotificationStatusOnNoteCreated` tilbage til `Pending`; den afvises for en kalder uden de tilladelser, for en note, der blev slået op uden at give abonnenterne besked, og mens notens notifikation er ved at blive sendt.

:::details Hvordan hændelsens notifikation 'oprettet' fortsætter
Hændelsens notifikation 'oprettet' holder også styr på de statussider, den er sendt fuldt ud til, og **Prøv igen** på hændelsens **Oversigt** springer dem over. På de andre sider fortsætter den med de abonnenter, der ikke har fået den endnu. Bekræftelsen af **Prøv igen** tilbyder **Send den igen til alle statussider, også de sider, der allerede er nået**, hvilket gør den til **Send igen til alle sider**, og **Send igen** efter en succes sender den til hver side igen. Se [Én statusside pr. målgruppe](/docs/status-pages/one-status-page-per-audience#tilføjelse-af-statussider).
:::

### Rediger en offentlig note

**At redigere en offentlig note sker i stilhed, medmindre du beder om andet.** Notens redigeringsformular har et afkrydsningsfelt **Underret abonnenter om denne opdatering**, umarkeret hver gang. Markér det for en ændring, abonnenterne skal kende til, så får de den redigerede note, markeret som en opdatering; noten viser så et andet mærke for opdateringen ved siden af det oprindelige, med sin egen **Prøv meddelelse igen** efter en fejl:

| Mærke for opdateringen        | Hvad det betyder                                    |
| ----------------------------- | --------------------------------------------------- |
| **Opdatering i kø**           | Venter på næste kørsel af afsendelsesjobbet.        |
| **Sender opdatering**         | Jobbet arbejder sig gennem listen over abonnenter.  |
| **Opdatering sendt**          | Hver abonnent fik den redigerede note sendt.        |
| **Opdatering mislykkedes**    | Ikke alle abonnenter fik den sendt.                 |
| **Opdatering ikke sendt**     | En af portene ovenfor stoppede den.                 |

En sendt opdatering tilbydes ikke igen: rediger noten med afkrydsningsfeltet markeret for at sende den seneste tekst, eller send selve noten igen. Er den oprindelige notifikation ikke sendt endnu, går der ingen separat opdatering ud — den oprindelige tager redigeringen med. Er den ved at blive sendt lige da, venter opdateringen, til den er færdig, og går så ud. Afkrydsningsfeltet og opdateringens **Prøv meddelelse igen** kræver de samme tilladelser som at sende notens notifikation igen; uden dem kan du stadig redigere noten uden at give nogen besked. Se [Abonnenter og meddelelser](/docs/status-pages/subscribers#giv-abonnenter-besked-om-en-redigering).

Den faktiske besked, abonnenterne får, bygges med en skabelon pr. statusside og pr. kanal — e-mail, SMS, Slack og Microsoft Teams har hver deres skabelon til begivenheden **Hændelsesnote oprettet**, med variabler for statussidens navn og URL, linket til detaljerne, de berørte ressourcer, hændelsens alvorsgrad og titel, notens tekst, hændelsens etiketter, berørte statussider og brugerdefinerede felter samt et afmeldingslink pr. abonnent. Standardbeskederne pr. e-mail, i Slack og i Microsoft Teams viser også hændelsens brugerdefinerede felter, der er markeret med **Medtag i abonnentnotifikationer**, med deres aktuelle værdier. Se [Abonnenter og meddelelser](/docs/status-pages/subscribers) for, hvordan de skabeloner og kanaler sættes op.

## Godkendelse af offentlige noter

Et projekt kan få sine offentlige noter godkendt, før kunderne læser dem, så nogen tjekker en opdatering, for eksempel om et sikkerhedsbrud, før den går ud. Godkendelse er slået fra, indtil en Projektejer eller Projektadministrator slår den til og vælger, hvem der godkender: under **Hændelser → Indstillinger → Skabeloner og noter → Godkendelse af offentlige noter** for hændelser og hændelsesepisoder, og under **Planlagt vedligeholdelse → Indstillinger → Godkendelse af offentlige noter** for vedligeholdelseshændelser. Se [Godkendelse af offentlige noter](/docs/incidents/settings#godkendelse-af-offentlige-noter).

Mens den er slået til, siger editoren, at noten offentliggøres, når den er godkendt, og nævner, hvem der godkender den, og **Slå opdatering op** bliver til **Send til godkendelse**. Noten gemmes med mærket **Venter på godkendelse** og viser under det, hvem der kan godkende den, og ved flere trin, hvilket den venter på. Indtil den er godkendt, gælder det for en note, at den:

- ikke vises på nogen statusside og ikke i nogen af deres RSS- og Atom-feeds;
- ikke giver nogen abonnent besked: dens notifikation sendes, når den offentliggøres, hvis **Giv abonnenter på statussiden besked** var markeret. Se [Offentlige noter, der venter på godkendelse](/docs/status-pages/subscribers#offentlige-noter-der-venter-på-godkendelse);
- ikke slås op i hændelsens Slack-, Microsoft Teams-, Mattermost- eller Matrix-kanaler, og at dens ejere først får besked om den, når den er offentliggjort;
- ikke starter nogen arbejdsgang og holdes uden for det, OneUptime AI læser, så den aldrig dukker op i en udkastnote;
- kun viser sine billeder til projektets medlemmer.

Enhver ny offentlig note venter, uanset hvor den skrives: i dashboardet, gennem API'et, af en arbejdsgang eller OneUptime AI, fra Slack, Microsoft Teams eller Mattermost, af en SLA-regels påmindelse eller sammen med et tilstandsskift.

**Godkende og afvise.** De personer, som det trin, en note venter på, nævner, og medlemmerne af de teams, det nævner, ser **Godkend** og **Afvis** på noten og får besked om, at den venter, gennem de notifikationsindstillinger, de har valgt: se [Godkendelse af offentlige noter](/docs/notifications/notification-settings#godkendelse-af-offentlige-noter). På det sidste trin hedder **Godkend** i stedet **Godkend og offentliggør**, og noten offentliggøres med det samme, dateret til det øjeblik, den offentliggøres, medmindre dens tidspunkt blev valgt, da den blev skrevet. Når den er offentliggjort, bærer den mærket **Godkendt** og en linje, der nævner, hvem der godkendte den, og dens post i feedet og dens besked i hændelsens kanaler slutter med de samme navne. **Afvis** spørger **Hvorfor afviser du den?**, og den, der skrev noten, ser begrundelsen. Ingen godkender eller afviser en note, de selv har sendt, ingen godkender to trin af den samme note, og en API-nøgle godkender intet: godkendere er mennesker.

**Send den igen.** En afvist note holdes væk fra statussider, markeret **Afvist**. Den, der må redigere den, kan ændre den eller sende den, som den er, med **Send til godkendelse igen**; i begge tilfælde begynder dens godkendelse forfra fra det første trin. At redigere en note, der stadig venter, starter også dens godkendelse forfra: en godkendelse gælder de ord, den fik forelagt.

**Rediger en offentliggjort note.** En redigering venter også. Redigeringsformularen siger det, og **Send redigering til godkendelse** gemmer den. Statussider bliver ved med at vise noten, som den blev godkendt, noten viser redigeringen under **Foreslået redigering**, markeret **Redigering venter på godkendelse** eller, når den er afvist, **Redigering afvist**, og **Træk redigering tilbage** kasserer den. Filerne på en offentliggjort note kan ikke ændres, mens godkendelse er slået til: slå i stedet en ny note op med filerne. En redigering, der sendes, mens nogen tager stilling til noten, gemmes ikke: genindlæs siden, og lav den igen.

**Slå godkendelse fra.** Fra da af offentliggøres nye noter, så snart de slås op. En note, der stadig ventede eller blev afvist, tilbyder **Offentliggør nu** til dem, der må redigere den, hvilket offentliggør den, som den er, uden godkendelse, og feedet siger det.

**Fra Slack, Microsoft Teams og Mattermost.** Formularen til at tilføje en note siger, at en offentlig note slås op på statussiden, når den er godkendt. Den, der sender en, får at vide, at den er sendt til godkendelse, og hvem den venter på: i en besked, kun vedkommende kan se, i Slack og Mattermost, og i samtalen i Microsoft Teams. En note, der gemmes fra en 📣- eller 📢-reaktion, siger det samme i sin bekræftelse. Kanalen hører om noten, når den offentliggøres.

**Godkend fra Slack, Microsoft Teams og Mattermost.** Godkendere, der slår Slack, Microsoft Teams eller Mattermost til for **Godkendelse af offentlige noter** under **Brugerindstillinger → Notifikationsindstillinger**, får noten der, i en direkte besked fra OneUptime: hvem der sendte den, hvilket trin den venter på, og knapper til at godkende den, afvise den eller åbne den i OneUptime. Et tryk afgør som den OneUptime-konto, deres chatkonto er forbundet til, efter de samme regler som knapperne på noten, og en afvisning kræver også en begrundelse der. Kun de ser svaret. Hvis en anden afgjorde først, eller noten eller dens trin ændrede sig, efter beskeden blev sendt, afgøres intet, og svaret siger, hvad der skete. Når noten er afgjort, ændres hver godkenders besked om den, så den siger, hvad der skete, og kun linket til OneUptime er tilbage. Når godkendelsestrinnene ændres, mens den venter, ændres beskederne om et trin, den ikke længere venter på, på samme måde, og det samme gør beskeden til enhver, som dens trin ikke længere spørger; dem, den nu venter på, får deres egen besked med knapperne. Se [Slack](/docs/workspace-connections/slack), [Microsoft Teams](/docs/workspace-connections/microsoft-teams) og [Mattermost](/docs/workspace-connections/mattermost).

Feedet registrerer hvert trin som en post af typen `PublicNoteApproval`: en note sendt til godkendelse, godkendt eller afvist, en trukket redigering eller en note offentliggjort uden godkendelse. Disse poster slås ikke op i chatkanaler; den offentliggjorte note gør.

## Hændelsens feed

Kortet **Hændelsesfeed** står nederst i venstre kolonne på hændelsens side **Oversigt**. Det er hændelsens historie som en tidslinje. Hver dag har en overskrift med sin dato, siger, når det er i dag eller i går, og nævner den tidszone, tidspunkterne står i: den fra dine brugerindstillinger, ellers din browsers. Hver post viser det tidspunkt, den skete, medmindre posten over den skete i samme minut, og i den seneste time også hvor længe siden; peg på tidspunktet for den fulde dato og tid. Ved siden af tidspunktet står ikonet for postens type og en sætning, der begynder med avataren og navnet på den, der forårsagede den. Det, nogen har skrevet, som en note eller en grundårsag, står for sig selv i et kort under sætningen. Tre eller flere poster af samme type i træk inden for fem minutter, som vagtopdateringer, notifikationer til ejere eller abonnenter eller regler, der kørte, foldes sammen under den første bag en knap, der viser resten. Som standard står de nyeste poster øverst.

Nogle poster har ekstra detaljer — en notifikation til ejerne viser for eksempel de ejere, den nåede, og dem, den ikke nåede, med grunden, og en notifikation til abonnenterne viser hver statusside, den gik til, med antallet af sendte og fejlede beskeder på hver kanal og det emne, dens e-mail gik ud med, efterfulgt, når den sendte nogen, af de værdier i brugerdefinerede felter, den satte ind i en besked, under **Custom fields sent**. De detaljer foldes ud under posten: **Vis ejere** på en notifikation til ejerne, **Vis hele rapporten** på den grundårsag, en AI-undersøgelse slog op, og **Vis detaljer** på de øvrige. **Skjul detaljer** folder dem sammen igen.

En note skrives øverst på kortet, i notesidernes editor, så hændelsen og dens tidslinje er i syne, mens du skriver:

- **Skriv en privat note…** — editoren fra siden **Private noter**, åbnet fra linjen med den tekst: skriv noten, og derefter **Tilføj note**.
- **Tilføj offentlig note** — editoren fra siden **Offentlige noter**, åbnet ved siden af den linje eller med **Udgiv opdatering** øverst på siden: skriv noten, og derefter **Slå opdatering op**. Skabeloner, **Udkast med AI**, vedhæftninger, **Giv abonnenter på statussiden besked** med hvem den når, og **Forhåndsvisning** er der alle. Noten slås op nu; for at tilbagedatere den vælger du **Slået op nu**.

Den åbne editor siger altid, hvilken af de to du skriver. **Privat** og **Offentlig** i den gør det, du har skrevet, til den anden slags, medmindre du allerede er begyndt på en note af den slags: så går de til den kladde, og din tekst bliver, hvor den var. En, der kun må skrive den ene slags, får den tilbudt. For en, der ikke må skrive nogen af dem, er **Udgiv opdatering** låst, med navnet på den manglende tilladelse. Når en note er slået op, folder editoren sig sammen, og feedet viser den.

Kortets hoved har også en menu **Handlinger**, så du kan handle uden at forlade tidslinjen:

- **Kør runbook** — start et [runbook](/docs/runbooks/index) for denne hændelse.
- **Udfør vagtpolitik** — tilkald én eller flere politikker efter behov. Hver politik, du vælger, tilkalder sine personer, indtil en af dem svarer, eller hændelsen er løst, også når nogen allerede har bekræftet hændelsen. Den er slået fra på en løst hændelse, og arkiverede politikker, som ikke tilkalder nogen, tilbydes ikke. Slå **Tilkald dem som observatører** til for i stedet at holde politikkernes personer orienteret: Deres svar siger kun, at de har set tilkaldet, og hændelsen bliver ikke bekræftet.

Alt andet ligger bag knappen **⋯** ved siden af, den samme knap **Flere indstillinger**, som et tabelkorts hoved har, så hovedet viser så få knapper som muligt:

- **Nyeste først** / **Ældste først** — den rækkefølge, feedet læses i. Et flueben markerer den, der bruges, og din browser husker valget for hver hændelses feed.
- **Filtrér efter begivenhedstype** — en dialog med feedets begivenhedstyper, hver med det ikon, dens poster har, og et søgefelt, når listen er lang. Markér dem, der skal vises, og vælg **Anvend filtre**; med intet markeret vises hver begivenhedstype. Mens feedet er filtreret, siger en boks over det, hvor mange begivenhedstyper det viser, med et mærke for hver, **Rediger filtre** og **Ryd filtre**. Filteret gemmes ikke: forlad hændelsen, og dens feed viser alt igen.
- **Opdater** — henter feedet igen.

> [!NOTE]
> **Feedet kan kun tilføjes til, og det er ikke din revisionslog.** API'et tillader at oprette og læse feedposter, men ikke at opdatere eller slette dem, så ingen i stilhed kan omskrive en hændelses historik. Det er heller ikke permanent: på installationer med fakturering fjernes feedrækker, der er ældre end tre år. For en varig optegnelse over, hvem der ændrede hvad, bruger du **Avanceret → Auditlogs** i hændelsens sidemenu.

## Hvad feedet registrerer

Feedposter skrives af selve hændelsestjenesten, af begge notetjenester, af tilstandstidslinjen, af ændringer af ejere og medlemmer, af tilknytning og frakobling af advarsler, af regelmotorerne, af vagtens udførelse, af kørslerne af AI-undersøgelsen og postmortemmen og af cronjobbene til notifikationer. Begivenhedstyperne dækker:

- **Selve hændelsen** — `IncidentCreated`, `IncidentUpdated`, `IncidentStateChanged`. En post `IncidentUpdated` registrerer, hvad en redigering ændrede: titlen, beskrivelsen, grundårsagen, afhjælpningsnoterne, etiketterne, alvorsgraden, monitorerne og den status, der blev sat på dem, og de statussider, der blev tilføjet til eller fjernet fra hændelsens omfang. Den har en linje for hver værdi, der ændrede sig, og ingen for en værdi, der blev gemt, som den var, så at gemme et kort uden ændringer, eller en API-klient eller en arbejdsgang, der skriver hændelsen tilbage, som den er, tilføjer slet ingen post. Tekst, der lyder ens, er ens (linjeskift og mellemrummene omkring den undtaget), og etiketter er det samme sæt i enhver rækkefølge; en værdi, der blev ryddet, lyder som fjernet, og at fjerne alle etiketter som "All labels removed.". En advarsels poster **Alert updated** virker på samme måde.
- **Noter og rapporter** — `PublicNote`, `PublicNoteApproval`, `PrivateNote`, `RootCause`, `RemediationNotes`, `PostmortemNote`. En post `PostmortemNote` skrives, når postmortemmens note ændres, ikke hver gang postmortemmen gemmes.
- **Personer** — `OwnerUserAdded`, `OwnerTeamAdded`, `OwnerUserRemoved`, `OwnerTeamRemoved`, `IncidentMemberAdded`, `IncidentMemberRemoved` og `ChannelMemberAdded`, vist som **Kanalmedlem tilføjet**, for en person, der er tilføjet til hændelsens Slack-, Mattermost- eller Matrix-kanal fra dens side. Se [Hvem der er i en posts kanal](/docs/workspace-connections/slack#hvem-der-er-i-en-posts-kanal).
- **Tilknyttede advarsler** — `AlertLinked` og `AlertUnlinked`, vist som **Advarsel tilknyttet** og **Advarsel frakoblet**.
- **Notifikationer** — `OwnerNotificationSent`, `SubscriberNotificationSent`, `OnCallPolicy`, `OnCallNotification`.
- **Automatisering** — `LabelRuleExecuted`, `OwnerRuleExecuted`, `PrivacyRuleExecuted`, `OnCallRuleExecuted`, `AutoRemediation` og `EpisodeNotOpened`, vist som **Episode ikke åbnet**, når en grupperingsregel matchede hændelsen, men ikke kunne åbne en episode til den: posten siger hvorfor, og hændelsen er ikke i nogen episode, før du føjer den til en.
- **Videoopkald** — `VideoCallStarted`, `VideoCallFailed`, `VideoCallTranscriptAdded`, `VideoCallTranscriptRemoved` og `VideoCallSummary`: et opkald, der blev startet for hændelsen, med dets deltagerlink, årsagen til, at en udbyder ikke kunne starte et, et opkalds transskription, tilføjet af nogen, læst fra udbyderen eller fjernet, eller det, OneUptime AI læste i den, som også slås op i hændelsens kanaler. Se [Videoopkald](/docs/workspace-connections/video-calls).

Vagtposterne fortæller, hvordan hvert tilkald gik. Posten for et tilkald skrives, mens dets notifikationer sendes, før OneUptime ved, om de når frem, og nævner de kanaler, de sendes via: "On-call policy Payments is paging Nitin Kumar via push notification and email at Level 1 of 3." En notifikation, som personens »Sådan når man mig« sender senere, for eksempel et opkald ti minutter efter, får sin egen post ("… is paging Nitin Kumar again via phone call …"), og det samme gør en, der ikke kunne sendes ("… could not page Nitin Kumar via email …"). Det samme gør et opkald, som personen ikke tog, når Twilio melder, at det ringede ud eller ramte en optaget linje: "Nitin Kumar did not answer the phone call from on-call policy Payments at Level 1 of 3." Et opkald, som telefonsvareren besvarede, tæller også som ubesvaret, og dets indgang siger, om der blev lagt en besked: "… It went to voicemail, and a message was left." Hver kanal nævnes én gang pr. tilkald, så en push, der gentages, indtil nogen svarer, tilføjer ikke en linje hvert minut. Et svar nævner den notifikation, det kom fra: "Nitin Kumar acknowledged the page from on-call policy Payments at Level 1 of 3 via phone call." Et tilkald, der blev kvitteret på anden måde, for eksempel i selve OneUptime eller i appen OneUptime On-Call, nævner ingen kanal. Feedet siger aldrig, hvorfor en notifikation ikke kunne sendes, fordi en udbyders begrundelse kan indeholde et telefonnummer eller en e-mailadresse: hændelsens **Notifikationslogs** og personens egne **Vagtlogs** viser hvorfor.

Hver type får sit eget ikon, så du kan skimme et langt feed og finde tilstandsændringerne blandt snakken. AI-genererede analyser af grundårsagen markeres særskilt og vises i en begrænset Markdown-tilstand. Posten **Hændelse oprettet**, posten, der registrerer en ny titel, og posterne for at gå ind i eller ud af en episode viser en titel præcis, som den er skrevet: de escaper `\`, `[`, `]`, `*`, `_`, `~`, backticks og \< i den, så en titel ikke kan blive til et billede, rå HTML, en Slack-omtale som \<!here\>, et link, hvis tekst skjuler, hvor det fører hen, eller fed, kursiv eller kode. En adresse i en titel vises stadig som et link til den samme adresse.

Hver post nævner, hvem der lavede ændringen: personen med sit billede, eller, for en ændring, der er lavet med en API-nøgle til projektet, såsom en hændelse, som Jira Automation åbner via API'et, eller en note, som et script slår op, nøglen, med det navn, den havde dengang, og markeret som **API-nøgle**, sådan som revisionsloggen nævner den. En ændring, som OneUptime selv lavede, via en regel eller et notifikationsjob, nævner ingen. Dens besked i hændelsens Slack- og Microsoft Teams-kanaler begynder med den samme person eller nøgle, aldrig med den person, posten handler om; den, der har forbundet sin konto dér, nævnes, som det arbejdsområde kender vedkommende. Når en arbejdsgang eller en monitor giver nogen en rolle, nævner posten arbejdsgangen eller monitoren, og den, der giver sig selv en rolle, står som den, der påtog sig den. Hver persons navn linker til vedkommendes side under **Brugere**.

At knytte en advarsel registreres også på advarslen. Advarsler har deres eget feed, hvor den samme ændring vises som **Tilknyttet hændelse** (`LinkedToIncident`) eller **Frakoblet hændelse** (`UnlinkedFromIncident`) med hændelsens navn. Kun hændelsens poster **Advarsel tilknyttet** og **Advarsel frakoblet** slås op i Slack og Microsoft Teams, så hver tilknytning annonceres én gang. En hændelse, der erklæres fra advarsler, får én post **Advarsel tilknyttet**, der nævner dem alle, i stedet for én pr. advarsel, og titlen på en privat advarsel eller hændelse udelades af den anden sides post. Se [Tilknyttede advarsler](/docs/incidents/linked-alerts).

Feeds respekterer hændelsers privatliv: for private hændelser filtreres feedet på samme måde som hændelsen.

## Ejere

Ejere er de personer og teams, der har ansvaret for en hændelse. De er modtagerne af notifikationerne om alt, hvad der sker med den — og de er grunden til, at en hændelse ikke går upåagtet hen, mens alle går ud fra, at en anden tager sig af den.

Åbn **Team → Ejere** i hændelsens sidemenu. Kortet **Ejere** viser et mærke med et antal og beskriver ejere som de personer og teams, der har ansvaret for denne hændelse, og som får besked om ændringer, med en løbende optælling som "2 people · 1 team". Ejere vises som overlappende avatarer; holder du musen over en, vises personens e-mail, eller posten markeres som et **Team**. Hændelsens **Oversigt** nævner også dens ejere i hovedet, teams først: op til tre og derefter et link til resten på denne side. Så længe hændelsen er åben, åbner **Tilføj** under dem den samme liste som **Tilføj ejer** på denne side, direkte i hovedet: klik på en person eller et team for at gøre dem til ejer — hovedet nævner dem med det samme, og listen forbliver åben til den næste. Så længe ingen ejer en åben hændelse, står **Tilføj** på deres plads og åbner den samme liste; en løst hændelse viser **Ingen**.

- Klik på **Tilføj ejer** for at åbne en vælger med et søgefelt til personer eller teams.
- Klik på fjernelseselementet på en avatar for at åbne bekræftelsen **Fjern ejer**, og derefter på **Fjern**.
- Er der endnu ingen ejere, siger kortet det og opfordrer dig til at tilføje en kollega eller et team, så de får besked om ændringer.

Brugere, der ejer, og teams, der ejer, er separate poster — at tilføje et team gør hvert medlem af teamet til ejer i notifikationsøjemed uden at nævne dem enkeltvis. Via API'et er de `/api/incident-owner-user` og `/api/incident-owner-team`.

Kun dit projekts egne teams og medlemmer kan være ejere. Vælgeren tilbyder kun dem, og ejere, der tilføjes via API'et, Terraform eller en arbejdsgang, holdes til det samme: et team fra et andet projekt, eller en, der ikke er medlem af projektet, afvises.

## Hvordan ejere tildeles

Der er fem veje ind på listen over ejere:

- **Ved erklæring** — den person, der erklærer en hændelse, bliver ejer, og **Ejere** under **Flere felter** på **Erklær hændelse** tilføjer flere: hvert team, personen er medlem af, er ét klik væk under feltet. Se [Hvem der ejer den](/docs/incidents/declaring-incidents#hvem-der-ejer-den).
- **Fra en hændelsesskabelon** — skabeloner har et felt **Ejere**: de personer og teams, der ejer hændelsen og får besked, når den oprettes eller opdateres, valgt fra den samme liste som **Tilføj ejer**. At oprette en hændelse fra skabelonen udfylder dem på forhånd, og de tilføjes, før hændelsens Slack- og Microsoft Teams-kanaler oprettes, så en notifikationsregel, der spørger, hvem der ejer hændelsen, matcher dem, og en regel, der inviterer hændelsens ejere til en ny kanal, også inviterer dem. Dashboardet, og en arbejdsgangs trin **Opret Hændelse (én post)** med en valgt **Hændelsesskabelon**, tilføjer dem uden beskeden "du er blevet tilføjet"; en [formular](/docs/forms/on-submit) med en skabelon giver dem besked og holder hændelsens notifikation **Hændelse oprettet** tilbage, indtil de er tilføjet. Se [Opret en hændelse](/docs/incidents/declaring-incidents).
- **Fra Ejerregler for hændelse** — matchende regler tilføjer ejere automatisk ved oprettelsen og igen, når hændelsens alvorlighed eller etiketter ændres.
- **Ved oprettelse via API'et** — brugere og teams, der angives som ejere med oprettelseskaldet, tilføjes på samme måde, før kanalerne oprettes, og uden beskeden "du er blevet tilføjet".
- **By hand** — elementet **Tilføj ejer** på siden **Ejere**, når som helst under hændelsen, eller **Tilføj** under ejerne i hovedet på **Oversigt**, så længe den er åben.

At tilføje den samme person to gange er ufarligt; ejere, der allerede er tildelt, kommer ikke med to gange.

## Ejerregler for hændelser

**Ejerregler for hændelse** tildeler automatisk brugere og teams som ejere, når matchende hændelser oprettes — det routinglag, der gør, at en databasehændelse lander hos databaseteamet, uden at nogen behøver tænke over det. Du finder dem under **Hændelser → Regler → Ejerregler**, og resten af hændelsesautomatiseringen dækkes i [Hændelsesindstillinger og automatisering](/docs/incidents/settings).

Regelformularen har to trin — **Match**, de betingelser, en hændelse skal opfylde, og derefter **Ejere**, hvad reglen tilføjer:

- **Ejere** — **Tilføj ejer** åbner én liste med personer og teams; klik på hver for at tilføje den, og fjern et valg med **×** på dets mærke. Når reglen matcher, tilføjes hver valgt person og hvert valgt team som ejer, og ejere, der allerede er tildelt, kommer ikke med to gange.
- **Nedarv ejere**, foldet sammen under **Ejere** — tildel ejere fra relaterede enheder i stedet for at nævne dem. **Nedarv ejere fra monitorer** gør hver ejer af hændelsens monitorer til ejer af hændelsen, og **Nedarv ejere fra værter**, **Nedarv ejere fra Kubernetes-klynger**, **Nedarv ejere fra Docker-værter**, **Inherit Owners From Podman Hosts** og **Nedarv ejere fra tjenester** gør det samme for de ressourcer. Sidst i sektionen opregner **Opretterens team** teams: når den person, der erklærer en matchende hændelse, er med i et af dem, bliver det team også ejer. Se [Opretterens team](/docs/configuration/label-and-owner-rules#opretterens-team).

En ny regel skal tilføje nogen: vælg mindst én ejer, slå en kontakt under **Nedarv ejere** til, eller sæt et team på listen under **Opretterens team**. API'et og Terraform afviser også en ny regel, der ikke tilføjer nogen. Dens **Navn** udfyldes ud fra de ejere, du vælger — eller, på en regel, der kun nedarver, ud fra dens kontakter (_Nedarv ejere fra: monitorer_) — indtil du selv skriver et navn. At redigere en regel kræver aldrig ejere, så en ældre regel, der ikke tilføjer noget, kan stadig omdøbes eller slås fra; listen markerer den med **Tilføjer intet**. Se [Etiket- og ejerregler](/docs/configuration/label-and-owner-rules).

**Underret ejere**, under **Flere felter**, styrer, om folk får det at vide. Lad det være slået til for rigtig routing; slå det fra for at tilføje ejere i stilhed — nyttigt, når en regel er en administrativ bekvemmelighed og ikke en tilkaldelse.

Hver kørsel af en regel skrives i hændelsens feed, så du altid kan se, om en person blev tilføjet af en regel eller af et menneske.

Regler kører, når en hændelse oprettes, og igen, hver gang dens alvorlighed eller etiketter ændres, mens den er åben. En hændelse, der hæves til en alvorlighed, som en regel matcher, eller får en etiket, som en regel matcher, får den regels ejere med det samme, med besked, som reglen siger, og hændelsens feed fortæller, at reglen nu matcher den, og hvorfor: Sådan overtager et team en hændelse, når den viser sig at ramme hele organisationen. Ejere fjernes aldrig, når hændelsen ikke længere matcher.

## Hvad ejerne får besked om

Fem jobs giver ejerne besked, og hvert kører én gang i minuttet:

| Notifikation               | Hvornår                                                      | Emne på e-mailen                                               |
| -------------------------- | ------------------------------------------------------------ | -------------------------------------------------------------- |
| **Hændelse oprettet**      | Cirka et minut efter, at hændelsen er erklæret.              | `[New Incident {number}] - {title}`                            |
| **En note blev slået op**  | En offentlig *eller* privat note slås op.                    | `[Update Incident {number}] - {title}`                         |
| **Tilstanden ændrede sig** | Hændelsen går til en anden tilstand.                         | `[{State} Incident {number}] - {title}`                        |
| **Du blev tilføjet**       | Du tilføjes som ejer.                                        | `You have been added as the owner of Incident {number} - {title}` |
| **Stadig ikke løst**       | En påmindelse, styret af tidspunktet for hændelsens næste påmindelse. | `[Reminder] Incident {number} is still {state} - {title}` |

Hver notifikation går ud på de kanaler, personen har slået til under **Brugerindstillinger → Notifikationsindstillinger** — e-mail, SMS, taleopkald, push, WhatsApp, Telegram, Slack, Microsoft Teams, Mattermost eller webhook — som afgør, hvad der faktisk sendes. Hver modtager kan slå hver af dem fra enkeltvis — indstillingerne pr. bruger handler om at sende dig notifikationerne om oprettet hændelse, opslået note, ændret tilstand, tilføjet ejer, tildelt medlem og påmindelse om, at den stadig er åben. En, der kun vil have et opkald ved tilstandsændringer, kan få præcis det. Se [Hændelsestilstande og alvorsgrader](/docs/incidents/states-and-severities) for, hvad en tilstandsændring betyder. Hvis OneUptime stopper, mens den sender en notifikation, får de personer, den endnu ikke var nået til, den, når OneUptime er tilbage, et par minutter forsinket, og ingen får den to gange.

**Hændelser uden ejer er ikke tavse.** Har en hændelse slet ingen ejere, falder notifikationsjobbene tilbage på Projektejere, så intet går tabt. Notifikationen **Hændelse oprettet** venter først på hændelsens ejere: den sendes cirka et minut efter, at hændelsen er erklæret, til alle de ejere, den har på det tidspunkt, også ejere, som et script, en arbejdsgang eller API'et tilføjer lige efter oprettelsen, og kun til Projektejere, hvis den stadig ikke har nogen. Den, som hændelsens vagttilkald allerede har nået, får ikke besked igen. Genstarter OneUptime, mens hændelsen erklæres, sendes notifikationen alligevel, højst et par minutter forsinket.

**Feedet viser bagefter, hvem der fik besked.** Under **Vis ejere** nævner notifikationens post de ejere, den nåede, og dem, den ikke nåede, med grunden, for eksempel at notifikationen er slået fra i deres indstillinger. Nåede den ingen, siger posten det. En notifikation, der er slået fra som standard, som den om en note, efterlader ingen post, så længe ingen ejer har slået den til. Kortet **Hvem fik besked** på **Oversigt** viser, på hvilken kanal hver enkelt fik besked, og hvad der mislykkedes.

## Næste skridt

:::cards
- [Hændelsesindstillinger og automatisering](/docs/incidents/settings): Ejerregler, noteskabeloner og resten af automatiseringen.
- [Abonnenter og meddelelser](/docs/status-pages/subscribers): Hvor offentlige noter ender, og hvem der modtager dem.
- [Én statusside pr. målgruppe](/docs/status-pages/one-status-page-per-audience): Hvilke statussider en hændelses noter når.
- [Hændelsestilstande og alvorsgrader](/docs/incidents/states-and-severities): Den tilstandsmaskine, der driver halvdelen af feedet.
:::
