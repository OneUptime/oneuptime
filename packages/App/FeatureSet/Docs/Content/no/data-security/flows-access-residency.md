# Dataflyter, tilgang og residens

Å vite hva et datalager inneholder, er bare halvparten. Datasikkerhet finner også ut hvor dataene går – hvilke tjenester som bruker datalageret, hvilke AI-leverandører og eksterne verter dataene når, og hvor de ble kopiert – hvem som kan nå hvert datalager, og om det ligger i regionene det har lov til. Alt dette kommer fra bevis OneUptime allerede har: sporene dine, skyens egne tilgangsinnstillinger og fingeravtrykk av det skanningene fant.

:::cards
- [Dataflyter](#dataflyter): Tjenester, AI-leverandører, eksterne verter og kopier.
- [Hvem som kan nå et datalager](#hvem-som-kan-nå-et-datalager): Hver identitet og tilgang, hva hver identitet når, og hvor eksponert datalageret er.
- [Residensregler](#residensregler): Regionene hver type data kan ligge i.
:::

## Dataflyter

```mermaid title="De fire typene dataflyt"
flowchart LR
    service["En tjeneste"] -->|"Bruker"| db["En database"]
    service -->|"AI-leverandør"| ai["En AI-leverandør"]
    service -->|"Ekstern vert"| host["En ekstern vert"]
    prod["Et produksjonsdatalager"] -->|"Kopier"| test["Et testdatalager"]
```

| Dataflyt | Hva det betyr | Hvor den kommer fra |
| --- | --- | --- |
| **Bruker** | En tjeneste snakker med et datalager. | Tjenestekartet, som OneUptime regner ut fra klient-spans fra tjenestene dine hvert tiende minutt. Hver database på det knyttes til sitt datalager etter navn, adresse eller endepunkt, så en database som ingen annen kilde lister opp, blir et eget datalager. |
| **AI-leverandør** | En tjeneste sender data til en AI-leverandør. | AI-kallene i tjenestens spor fra de siste 7 dagene, som nevner leverandøren de når. |
| **Ekstern vert** | En tjeneste kaller en vert utenfor systemene dine. | De eksterne tjenestene på tjenestekartet, etter adressen de kalles på. |
| **Kopier** | Ett datalager inneholder verdier fra et annet. | Fingeravtrykk av verdiene hver skanning fant: to datalagre deler data når fingeravtrykkene deres for én datatype overlapper med halvparten eller mer. |

En dataflyt bærer datatypene kilden inneholder, og sensitiviteten deres. En dataflyt er bekreftet når en skanning har bevist at dataene er der, ikke bare at det finnes en vei til dem: en kopi er det alltid, og en dataflyt til en AI-leverandør er det når tjenestens AI-samtaler inneholder data med sensitiviteten Konfidensiell eller Begrenset. En dataflyt som ikke er sett igjen på 30 dager, fjernes. Et kall er sett når tjenesten gjør det, og en kopi når skanningene finner de felles verdiene i begge datalagrene. En kopi slutter derfor 30 dager etter at dataene er borte fra ett av dem, og problemet om den løses av seg selv.

Tre kontroller leser dataflytene. [Produksjonsdata ble kopiert til et datalager utenfor produksjon](/docs/data-security/checks-and-issues#datahygiene) feiler på målet for en kopi. En kopi går fra produksjonsdatalageret når bare ett av de to er i produksjon, og ellers fra datalageret OneUptime fant først. [Sensitive data sendes til en AI-leverandør](/docs/data-security/checks-and-issues#ai) feiler på AI-samtalene til en tjeneste når de inneholder sensitive data, og nevner leverandørene de nådde. [Sensitive data ingen har brukt på 90 dager](/docs/data-security/checks-and-issues#datahygiene) feiler på et datalager med sensitive data som ingen tjeneste er sett bruke på 90 dager.

### Slik holdes fingeravtrykk private

En kopi finnes uten verdiene fra noen av datalagrene. For hver datatype en skanning finner med sikkerheten Høy, lager den en skisse av verdiene den leste, som en MinHash: 128 plasser, hver den minste verdien av én hashfunksjon over verdiene, der bare de laveste 16 bitene beholdes. To skisser stemmer overens på omtrent like mange plasser som de to verdimengdene overlapper, så en sammenligning av skisser anslår hvor mye av ett datalager som finnes i det andre.

- **Verdiene hashes med en nøkkel som tilhører prosjektet** (HMAC-SHA256), så ingen uten nøkkelen kan teste en kjent verdi mot en skisse, og skissene til to prosjekter kan aldri sammenlignes.
- **Bare 16 biter av hvert minimum forlater skanningen.** Ingen verdi, og ingen hash av en verdi, kan leses tilbake fra en skisse.
- **En skisse gjelder en datatype, ikke et felt.** Et datalager har én for hver datatype som er funnet i det med sikkerheten Høy, og ikke mer. Den fjernes når ingen skanning har funnet typen der på 30 dager.

## Hvem som kan nå et datalager

Konfigurasjonslesingen gjør hver skys egne tilgangsinnstillinger – bucket-policyer og ACL-er, rolletildelinger i Azure, IAM-bindinger i Google Cloud, delinger av øyeblikksbilder og på AWS hver rolles og hver brukers egne IAM-policyer – om til én liste over hvem som kan nå datalageret, på siden **Hvem kan nå det**. Tjenestene som tjenestekartet viser at kaller datalageret, står også på den:

| Kolonne | Hva den sier |
| --- | --- |
| **Hvem** | Hvem eller hva som har tilgang, slik skyen navngir det: `*`, en konto-ID, en ARN, en e-postadresse, en tjenestekonto, en tjeneste. En identitet som ikke er brukt på 90 dager, er merket slik. |
| **Type** | Public, Konto, Rolle, Bruker, Gruppe, Tjenesteprinsipal, Tjenestekonto eller Tjeneste. |
| **Tilgangsnivå** | Lesing, Skriving eller Administrator. |
| **Gitt via** | Hva som gir tilgangen: en bucket-policy, en ACL, en IAM-policy, en rolle den kan påta seg, en rolletildeling, en IAM-binding eller en deling av et øyeblikksbilde – eller, for en tjeneste, at spor så den bruke datalageret. |
| **Rekkevidde** | Hvem som helst på internett, utenfor kontoene dine – kontoene, abonnementene og prosjektene som er koblet til OneUptime – eller kontoene dine. |
| **Sist brukt** | Når identiteten sist brukte tilgangen sin, slik skyen oppgir det, eller når tjenestekartet sist så tjenesten kalle datalageret. |

Listen leses på nytt ved hver konfigurasjonslesing, og en tilgang skyen ikke lenger rapporterer, fjernes. [Mer enn 25 identiteter kan lese begrensede data](/docs/data-security/checks-and-issues#tilgang) teller leserne på den, og [Identiteter som ikke er brukt på 90 dager, kan fortsatt nå det](/docs/data-security/checks-and-issues#tilgang) feiler så lenge en identitet som ikke er brukt på 90 dager, kan nå de sensitive dataene. Tjenestene som bruker et datalager, er dataflytene av typen **Bruker**.

Ut fra det den leser, får hvert datalager en eksponering:

| Eksponering | Hva det betyr |
| --- | --- |
| **Offentlig** | Hvem som helst på internett kan lese det. |
| **Andre kontoer** | Kontoer utenfor de tilkoblede kontoene dine kan nå det. |
| **Tilgjengelig fra internett** | Nettverksendepunktet godtar tilkoblinger fra internett. |
| **Privat** | Bare dine egne kontoer og nettverk når det. |
| **Ukjent** | OneUptime kontrollerte det, men kunne ikke avgjøre det ut fra det som kunne leses. |
| **Ikke kontrollert ennå** | OneUptime har ikke kontrollert hvordan det kan nås ennå. |
| **Kan ikke kontrolleres** | OneUptime har ingen måte å kontrollere hvordan denne typen datalager kan nås på. |

Offentlig går foran delt, og delt går foran tilgjengelig: en offentlig bucket som også er delt med en annen konto, er Public. Eksponering bidrar til [risikoscoren](/docs/data-security/checks-and-issues#risikoscore) til et problem.

### Hver identitet, og hva den kan nå

På AWS lister lesingen opp kontoens brukere og roller én gang og avgjør, slik IAM gjør, hvilke av dem som når hver bucket og hver DynamoDB-tabell, og hvordan: hva policyene deres tillater minus hva de nekter, tillatelsesgrenser, og en tilgang som bare gjelder under betingelser, sier det. En konto utenfor de tilkoblede kontoene dine som kan påta seg en rolle, når det rollen når. Hver identitets siste bruk kommer fra IAM for roller og fra kontoens legitimasjonsrapport for brukere.

**Datasikkerhet → Tilgang** viser hver identitet som kan nå datalagrene dine, den mest risikable først: hva den når og hvor sensitivt det er, det meste den kan gjøre og når den sist ble brukt, med filtre for **Utenfor kontoene dine**, **Ikke brukt på 90 dager** og **Kan endre sensitive data**. Hver åpner sin egen side: hvert datalager den kan nå, det mest sensitive først, og risikopoengsummen del for del. Under dem viser Tilgang hver tilgang fra utenfor kontoene dine.

| Hva som legges til en identitets risiko | Poeng |
| --- | --- |
| De mest sensitive dataene den når | 50 for Begrenset, 30 for Konfidensiell, 10 for Intern |
| Den kan skrive til eller administrere et Konfidensielt eller Begrenset datalager | 15 |
| Den er hvem som helst på internett, eller utenfor kontoene dine | 20 for hvem som helst, 15 for utenfor |
| Den er ikke brukt på 90 dager og når interne, konfidensielle eller begrensede data | 10 |
| Hvor mange sensitive datalagre den når | 1 for hvert, opptil 5 |

Poengsummen er høyst 100. En rolle fra en konto utenfra som kan endre ett datalager med kortnumre, får 50 + 15 + 15 + 1 = 81.

## Se et datalagers veier på ett kart

**Oversikt** for et datalager tegner på ett kart hvem som kan nå det og hvor dataene kan gå, slik at en vei gjennom flere trinn kan leses med ett blikk. Til venstre står hvem som kan nå datalageret: ett kort for hver identitet, uansett hvor mange tilganger den har, med en pil inn i datalageret som sier det meste den kan gjøre: rød fra hvem som helst på internett, oransje fra utenfor kontoene dine. Deretter kommer tjenestene som bruker datalageret, og til høyre står hvor dataene kan gå fra dem: AI-leverandørene og de eksterne vertene som tjenestene kaller, og datalagrene som har kopier av dataene.

En pil som bærer data, er farget etter hvor sensitive dataene er, og stiplet til en skanning har funnet dataene i den andre enden. En tjenestes AI-kall og eksterne kall sier hvor datalagerets data kan gå, ikke at de gikk dit, så pilene deres forblir stiplede til en skanning bekrefter dem. Hver kolonne viser de mest risikable kortene først og samler resten i ett kort som åpner **Hvem kan nå det** eller **Dataflyter**, der alle er oppført. Klikk på et kort for å åpne identiteten, tjenesten eller datalageret.

## Residensregler

En residensregel sier hvor en type data kan ligge. Legg til en under **Datasikkerhet → Innstillinger → Residensregler**:

| Felt | Hva det gjør |
| --- | --- |
| **Navn** | Hva regelen er, for eksempel Personopplysninger fra EU blir i EU. |
| **Tillatte regioner** | Regionene dataene kan lagres og kopieres i, skrevet slik skyen din navngir dem. En regel uten regioner kontrollerer ingenting. |
| **Datakategorier** | Datakategoriene den dekker. Tom dekker alle typer personopplysninger. |
| **Data om personer i** | Bare data om personer i disse landene, som ISO 3166-1-koder, for eksempel `DE` eller `IN`. Tom dekker data om personer hvor som helst. |
| **Beskrivelse** | Hva regelen er til, for eksempel Dataene til kundene våre i EU lagres bare i EU. |
| **Aktivert** | Om datalagre kontrolleres mot regelen. |

Et datalager bryter en regel når det inneholder data regelen dekker, og dets egen region, eller en region dataene kopieres til, ikke samsvarer med noen av de tillatte regionene. Kopier er regionene dataene i et datalager replikeres til: S3-replikering, den georedundante kopien til en lagringskonto, replikaene til en database. Datalageret feiler da [Data lagres utenfor regionene de kan ligge i](/docs/data-security/checks-and-issues#residens), med regionen og regelen det brøt.

### Regioner og jokertegn

En `*` i en tillatt region står for hvilke som helst tegn, store og små bokstaver regnes som like, og mønsteret må samsvare med hele regionen:

| Tillatt region | Samsvarer med | Samsvarer ikke med |
| --- | --- | --- |
| `eu-*` (AWS) | `eu-west-1`, `eu-central-1` | `us-east-1`, `us-eu-1` |
| `europe-*` (Google Cloud) | `europe-west1`, `europe-north1` | `us-central1` |
| `westeurope` (Azure) | `westeurope` | `northeurope` |

List opp ett mønster for hver sky du bruker: `eu-*`, `europe-*`, `westeurope` og `northeurope` holder sammen data i Europa i alle tre.

### Hvem dataene i et datalager gjelder

OneUptime leser ut fra selve dataene hvem dataene i et datalager gjelder. En datatype som hører til ett land, sier at personene er i det landet: et tysk skatte-ID-nummer sier `DE`, et indisk Aadhaar-nummer `IN`, et britisk NHS-nummer `GB`. Datalageret oppgir disse landene som landene til de registrerte, og en regel som er begrenset til personer i bestemte land, dekker bare datalagrene som inneholder dataene deres. [Sensitive datatyper](/docs/data-security/data-types#innebygde-datatyper) nevner landet til hver datatype som har et.

## Neste steg

:::cards
- [Kontroller og problemer i Datasikkerhet](/docs/data-security/checks-and-issues): Hver kontroll disse dataflytene, tilgangene og reglene gir data til.
- [Samsvar i Datasikkerhet](/docs/data-security/compliance): Hvordan residens og tilgang teller for GDPR, LGPD og DPDP.
- [Topologi](/docs/telemetry/topology): Tjenestekartet dataflytene kommer fra.
:::
