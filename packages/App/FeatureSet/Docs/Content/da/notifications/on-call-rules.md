# Sådan når man mig

Dine vagtregler afgør, hvordan et tilkald når dig: hvilke af dine notifikationsmetoder OneUptime prøver, og hvor lang tid efter tilkaldets start. Hver slags tilkald har sine egne regler, ét sæt pr. alvorlighed, så en kritisk hændelse kan ringe til dig med det samme, mens en mindre advarsel venter på en e-mail. Du sætter dem op under **Brugerindstillinger → Sådan når man mig**.

> [!NOTE]
> Disse regler er kun dine. **Vagtregler** under **Hændelser → Regler** og **Advarsler → Regler** er noget andet: de afgør, hvilke vagtpolitikker en ny hændelse eller advarsel kører.

:::cards
- [Sådan når et tilkald dig](#sådan-når-et-tilkald-dig): Dine regler for ét tilkald, trin for trin.
- [Én rækkefølge til alt](#én-rækkefølge-til-alt): De trin, hvert kald prøver, sat op én gang.
- [De regler, du starter med](#de-regler-du-starter-med): Hvad hver bekræftet metode tilføjer, og hvordan du skærer ned.
- [Tilføj en regel](#tilføj-en-regel): En metode og en ventetid for én alvorlighed.
- [Push-regler](#push-regler): Bryd igennem lydløs, og gentag, indtil nogen bekræfter.
:::

## Sådan når et tilkald dig

En vagtpolitik tilkalder dig, når en af dens eskaleringsregler nævner dig, et team, du er med i, eller en vagtplan, hvor du har vagt. OneUptime gennemgår så dine regler for den slags tilkald og dens alvorlighed: hver regel udløses via sin egen metode, når dens ventetid er gået, regnet fra tilkaldets start. At bekræfte hændelsen eller advarslen, fra en hvilken som helst besked eller i OneUptime, stopper hver regel, der ikke er udløst endnu.

```mermaid title="Ét kritisk tilkald, tre regler, indtil du bekræfter"
flowchart TB
    page["En kritisk hændelse<br/>tilkalder dig"] --> first["Med det samme:<br/>push-notifikation"]
    first --> second["Efter 5 minutter:<br/>sms"]
    second --> third["Efter 10 minutter:<br/>telefonopkald"]
    ack["Du bekræfter"] -.->|"stopper resten"| third
```

De fleste beskeder kan bekræfte tilkaldet: e-mails, sms'er og beskeder i WhatsApp, Telegram, Slack, Microsoft Teams og Mattermost har et bekræftelseslink, og et opkald beder dig trykke 1. Kan du ikke tage et tilkald, kan du eskalere det fra de samme beskeder, og et opkald beder dig trykke 2: politikken tilkalder straks sit næste niveau, og du bliver ikke tilkaldt om det igen. Se [Eskalér et tilkald](/docs/on-call/escalation-rules#eskalér-et-tilkald). Hvert tilkald, du får, står under **Brugerindstillinger → Tilkaldelser og opkald → Vagtlogs**, hvor **Vis tidslinje** viser hver sendt besked, og hvad der blev af den, sådan som dens notifikationslog siger det: **Leveret** for en SMS, som operatøren har leveret, **Læst** for en WhatsApp-besked, du har åbnet, og **Ringer op**, mens et opkald stadig ringer.

I en storm af advarsler kan dit projekt holde sms'er og opkald tilbage, når du har fået så mange, som det tillader, og sende dig én opsummering i stedet: se [Begræns sms'er og opkald i en storm af advarsler](/docs/on-call/policies#begræns-smser-og-opkald-i-en-storm-af-advarsler).

### Hvad et opkald siger

Et opkald siger, hvem det er fra, hvad der er sket, hvor alvorligt det er, og hvilket nummer det har, derefter hvilken tast der gør hvad og til sidst titlen. Du kan trykke på en tast når som helst, også mens opkaldet stadig taler. Trykker du ikke på nogen, siger opkaldet detaljerne og tasterne én gang til, venter 10 sekunder og lægger på, og tilkaldet forbliver ubekræftet:

```text
This is a call from Acme Production.
A new Critical Incident has been created: I N C 42.
Press 1 to acknowledge, or 2 to escalate.
Checkout API is down for customers in Europe.
(5 seconds)
A new Critical Incident has been created: I N C 42.
Checkout API is down for customers in Europe.
Press 1 to acknowledge, or 2 to escalate.
(10 seconds)
You did not press a key, so this incident is not acknowledged. Good bye.
```

Trykker du på en tast, som opkaldet ikke tilbød, for eksempel 3, # eller *, siger opkaldet "That key does nothing." og beder igen om en tast. Det sker højst to gange, lige så mange gange som opkaldet siger tasterne, når du ikke trykker på nogen; derefter afslutter en forkert tast opkaldet, og tilkaldet forbliver ubekræftet. Tasterne 1 og 2 virker, som de altid har gjort. Et opkald gennem jeres egen [SIP Voice Gateway](/docs/self-hosted/air-gapped-sms-and-calls) tilbyder også 3, som løser det, tilkaldet handler om.

Opkaldet nævner dit projekt. Et opkald, der ikke hører til et projekt, for eksempel en bekræftelseskode, nævner OneUptime eller det navn, din selvhostede installation bruger. En titel på mere end cirka 100 tegn afkortes efter et helt ord, og OneUptime gemmer hele titlen. Bogstaverne i et nummer som `INC-42` siges ét ad gangen, så stemmen aldrig læser dem som et ord.

En Projektejer eller Projektadministrator kan vælge, hvad opkald siger i stedet for titlen, i **Besked til opkald**, sammenklappet under **Yderligere indstillinger** på **Projektindstillinger → Notifikationer → Notifikationskanaler**. En besked kan sige hændelsens eller advarslens `{{title}}`, `{{severity}}`, `{{resourcesAffected}}`, `{{state}}`, `{{number}}` og `{{description}}`: med `{{severity}} on {{resourcesAffected}}. {{title}}.` siger opkaldet ovenfor "Critical Incident on Checkout API, payments-db. Checkout API is down for customers in Europe." efter tasterne og igen sammen med dem. Resten af opkaldet, fra hvem det er fra til tasterne og farvel, forbliver OneUptimes, på opkaldets sprog; beskeden siges, som du skriver den. En sætning, der nævner noget, hændelsen eller advarslen ikke har, for eksempel en beskrivelse, springes over, og er der intet tilbage at sige, siger opkaldet titlen. Et opkald siger op til 150 tegn af beskeden og 100 af hver enkelt værdi, afkortet efter et helt ord, og udelader webadresser. Kortet viser opkaldet for en eksempelhændelse, mens du skriver. Gennem API'et er beskeden projektets `callMessageTemplate`.

Et opkald er på det sprog, du bruger OneUptime på, når den Twilio-konto, det går ud gennem, taler med en af OneUptimes stemmer: alt, hvad det siger, svarene på dine taster medregnet, med en stemme på dit sprog, en kvindestemme, hvis kontoens stemme er en kvindestemme, og en mandsstemme, hvis den er en mandsstemme. Tasterne er de samme: 1 for at bekræfte, 2 for at eskalere. Et opkald gennem en konto, der beholder sin standardstemme, er på engelsk, og det samme er et opkald til en, der bruger OneUptime på persisk, som ingen stemme taler: se [Den stemme, opkaldene taler med](/docs/self-hosted/twilio-integration#den-stemme-opkaldene-taler-med).

Opkaldet, der bekræfter dit telefonnummer, er også på dit sprog: det siger sin kode ét ciffer ad gangen, med en pause mellem cifrene, tre gange. Det samme gælder SMS'en med din bekræftelseskode: koden står til sidst som almindelige cifre, og den fylder én SMS uanset dit sprog. Et opkald gennem din installations egen [SMS- og opkaldsgateway](/docs/self-hosted/sms-and-call-gateway) får sine ord på dit sprog, og gatewayen vælger stemmen.

## Én rækkefølge til alt

**Brugerindstillinger → Sådan når man mig** åbner med din rækkefølge: nummererede trin, som hvert kald prøver efter tur, for hændelser, advarsler og episoder af enhver alvorlighed. Hvert trin er et tidspunkt, for eksempel med det samme eller efter 5 minutter, med de metoder, der sendes samtidig da. Et senere trin sendes kun, hvis ingen har bekræftet kaldet inden da.

:::steps
### Tilføj en måde at nå dig på

Klik på **Tilføj** ved et trin for at sende en af dine bekræftede metoder på trinnets tidspunkt, eller på **Tilføj trin** for at starte et nyt trin efter det sidste. Et nummer eller en adresse, der stadig venter på sin kode, står under **Ikke bekræftet endnu**, med **Bekræft**. Et nummer til sms eller opkald, som en administrator har tilføjet for dig, kan komme på et trin, før du bekræfter det, markeret **Ikke bekræftet**, hvis din server tillader det: se [En kollegas regler](#en-kollegas-regler). Uden at forlade siden sender **Tilføj din telefon** under trinnene en kode til dit nummer, og når det er bekræftet, tilkalder nummeret dig via sms og telefonopkald; **Brug denne browser** og **Hent appen** tilføjer push på samme måde.

### Vælg, hvornår den bruges

Klik på et trins tidspunkt, for eksempel **Med det samme**, og vælg et andet, op til en time: hele trinnet flytter med. Et push-trin siger også, hvordan det lyder, og om det gentages: se [Push-regler](#push-regler).

### Gem den

Klik på **Gem ændringer**, som vises, så snart noget er ændret. Det skriver de samme regler i hvert kort på hver fane: de regler, du ville tilføje til hvert kort i hånden.
:::

**Test dine kald**, nederst på siden, sender dig et testkald gennem dem. Under **Alvorlighed** vælger du, hvilke af dem du vil teste: dem for hændelser, hændelsesepisoder, advarsler eller advarselsepisoder med en bestemt alvorsgrad.

Når din server ikke kan sende e-mail, sms eller telefonopkald lige nu, er et trin af den slags markeret **Sendes ikke lige nu**, og siden siger én gang, hvem der kan sætte det op.

Når en alvorlighed fortjener noget andet, åbner **Anderledes for nogle alvorligheder**, knappen ved siden af titlen, fanerne og kortene, der er beskrevet nedenfor. Et kort, der afviger fra din rækkefølge, er markeret med **Afviger fra rækkefølgen**. Siden åbner stadig på dine trin og viser under dem hvert kort, der afviger, og hvad det gør i stedet. **Gem ændringer** lader de kort være, som de er; **Brug denne rækkefølge for alle alvorligheder**, sidst i listen, giver dem også din rækkefølge, efter at have nævnt de kort, der mister deres afvigelse. En alvorlighed, dit projekt har arkiveret, beholder sine egne regler.

En vagtpolitik bestemmer, hvem der kaldes, og hvornår dens næste niveau kommer. Hvordan du nås, er denne rækkefølge, for hver politik, der kalder dig.

## De fire faner

**Brugerindstillinger → Sådan når man mig** har en fane for hver slags tilkald. Hver fane har et kort pr. alvorlighed, med det navn og den farve, dit projekt har givet den:

| Fane | Tilkald for | Kort for |
| --- | --- | --- |
| **Hændelser** | Hændelser | Hændelsers alvorligheder |
| **Hændelsesepisoder** | Episoder, der samler hændelser | Hændelsers alvorligheder |
| **Advarsler** | Advarsler | Advarslers alvorligheder |
| **Advarselsepisoder** | Episoder, der samler advarsler | Advarslers alvorligheder |

En episode tilkalder dig gennem sine egne vagtpolitikker, adskilt fra hændelserne eller advarslerne i den, og derfor har dens regler deres egen fane. Sidens adresse angiver den åbne fane, for eksempel `/dashboard/{projectId}/user-settings/on-call-rules?type=alerts`; de andre værdier er `incident-episodes` og `alert-episodes`, og uden `type` åbner siden på **Hændelser**.

En alvorlighed, som dit projekt har arkiveret, kommer efter de andre, markeret med **Arkiveret**, så længe du har regler for den: Hændelser og advarsler, der stadig har den, tilkalder dig efter dem. Du kan ændre eller fjerne de regler, men ikke tilføje nye.

## De regler, du starter med

Hver metode, du bekræfter, får en regel på hvert kort på hver fane, sendt så snart du bliver tilkaldt. Din login-e-mail har dem fra den dag, du blev medlem, så et tilkald altid når dig. Bekræft et telefonnummer til sms, og hvert tilkald sender dig også en sms. En alvorlighed, du har slået fra med vilje, forbliver slået fra. Når dit projekt har en standardrækkefølge, følger en metode, du bekræfter, den i stedet: se [Standardrækkefølgen](#standardrækkefølgen).

Det er en sikker start, og som regel for meget. Skær det ned til det, hver alvorlighed fortjener:

| Alvorlighed | Et fornuftigt sæt |
| --- | --- |
| Kritisk | Push med det samme, et opkald efter 5 minutter |
| Alvorlig | Push med det samme, en sms efter 10 minutter |
| Mindre eller lav | En e-mail med det samme |

Dine egne regler har ingen stille timer: hold lave alvorligheder på e-mail, eller på en push-regel sat til **Normal**, så de aldrig vækker dig. For at lade tilkaldelsen for en lav alvorlighed vente på arbejdstiden for alle, sætter du den vagtregel, der tilkalder, til **Kun i arbejdstiden**: se [Vagtregler](/docs/alerts/settings#vagtregler).

## Standardrækkefølgen

Et projekt kan have en standardrækkefølge: hvordan et medlem tilkaldes, når det bekræfter en måde at blive nået på. En Projektejer eller Projektadministrator angiver den i **Standardrækkefølge for nye medlemmer**, sammenklappet under **Yderligere indstillinger** på **Projektindstillinger → Notifikationer → Notifikationskanaler**, med kanaler i stedet for nogens egne enheder: for eksempel push med det samme og et telefonopkald efter 5 minutter.

Med en standardrækkefølge får en metode, du bekræfter, en regel ved hvert af sin kanals trin, på hvert kort på hver fane, og en kanal, som rækkefølgen udelader, får ingen. Regler, du allerede har, ændres aldrig, og et tilkald, der ikke finder nogen regel, falder stadig tilbage på dine bekræftede metoder.

For at give den til medlemmer, der allerede har regler, bruger en administrator **Anvend standardrækkefølge** på siden Parathed: se [Anvend standardrækkefølgen](/docs/on-call/readiness#anvend-standardrækkefølgen). Hver af dem får én e-mail.

For selv at følge den skal du klikke på **Start fra projektets standardrækkefølge** ved siden af **Anderledes for nogle alvorligheder**. Dine trin bliver standardens, med dine egne bekræftede metoder eller et nummer markeret **Ikke bekræftet**, hvis din server tillader det: en måde, der endnu ikke kan nå dig, udelades og nævnes, og du beholder dine egne trin i stedet. Intet ændres, før du klikker på **Gem ændringer**.

**Telefon for folk på vagt**, ved siden af, beder alle på vagt om at have et bekræftet nummer til sms, telefonopkald eller WhatsApp, eller et nummer til sms eller opkald, der er markeret **Ikke bekræftet**, hvis din server tillader det. Så længe du ikke har et, siger denne side det over **Tilføj din telefon**, og Parathed og Opsætningens tilstand nævner dig. Ingen bliver låst ude.

## Tilføj en regel

:::steps
### Åbn kortet

Gå til **Brugerindstillinger → Sådan når man mig**, åbn fanen for den slags tilkald, og find alvorlighedens kort.

### Vælg metoden

Klik på **Tilføj notifikationsregel**. Vælg under **Notifikationsmetode** en af dine bekræftede metoder; en metode, du ikke har bekræftet, bliver ikke tilbudt, undtagen et nummer til sms eller opkald, som en administrator har tilføjet, hvis din server tillader det: under dets navn står der **Tilføjet af administrator · Aktiv (Ikke bekræftet)**.

### Vælg, hvordan en push lyder

Vælg for en telefon under **Push-notifikation** enten **Kritisk advarsel** eller **Normal**. Vælg for enhver push-enhed **Gentag indtil bekræftelse**. Se [Push-regler](#push-regler).

### Sæt ventetiden

Vælg **Underret mig efter**: **Med det samme**, **5 minutter**, **10 minutter**, **15 minutter**, **30 minutter** eller **1 time**. Klik så på **Tilføj notifikationsregel** i dialogen.
:::

Kortet viser sine regler i rækkefølge efter ventetid, med **Notifikationsmetode** og **Underret efter** for hver.

## Ændr eller slet en regel

- **Rediger** i en regels række ændrer dens ventetid. Vil du sende en regel til en anden metode, så slet den, og tilføj en ny.
- Klik ved en push-regel på mærkatet under metoden for at skifte mellem **Kritisk advarsel** og **Normal**, eller for at ændre, hvor ofte den gentages. Det gemmes straks.
- **Slet** spørger først og fortæller, om alvorligheden står uden regel. En alvorlighed uden regel falder tilbage på dine bekræftede metoder; se [Når en alvorlighed ingen regel har](#når-en-alvorlighed-ingen-regel-har).

## Push-regler

En regel, der tilkalder en telefon, bestemmer, hvordan dens push lyder:

| Valg | Hvad telefonen gør |
| --- | --- |
| **Kritisk advarsel** | Ringer, selv når telefonen er på lydløs eller i Forstyr ikke, når Critical On-Call Alerts er slået til i appen OneUptime On-Call. En ny telefonregel starter her. |
| **Normal** | Følger telefonens indstillinger for lyd, lydløs og Forstyr ikke. |

En push-regel, til en telefon eller en browser, kan også sende sin push igen, indtil nogen bekræfter: **Gentag ikke**, standarden, eller **Hvert minut**, **Hvert 2. minut**, **Hvert 3. minut**, **Hvert 5. minut**, **Hvert 10. minut**, **Hvert 15. minut** eller **Hvert 30. minut**. Den gentages op til 10 gange mere og stopper, så snart hændelsen, advarslen eller episoden er bekræftet. Et tilkald, der fortsætter efter en bekræftelse, som et nyt tilkald, gentages, indtil nogen, det har tilkaldt, svarer, eller hændelsen, advarslen eller episoden er løst: [Når flere politikker tilkalder](/docs/on-call/policies#når-flere-politikker-tilkalder) nævner dem. Se [Kritiske vagtadvarsler](/docs/self-hosted/push-notifications#kritiske-vagtalarmer-tilsidesætter-lydløs-tilstand).

## Når en alvorlighed ingen regel har

En alvorlighed, dit projekt tilføjer senere, får regler inden for få minutter, lavet ud fra de valg, du allerede har truffet på den fane: de samme metoder, efter de samme ventetider, og en push, der lyder og gentages på samme måde. Havde du ingen regler på den fane, får den din bekræftede e-mail, med det samme. Når dit projekt har en standardrækkefølge, følger din e-mail den i stedet: se [Standardrækkefølgen](#standardrækkefølgen).

Et tilkald, der alligevel ikke finder en regel, sendes til dine bekræftede metoder alligevel, og du får en e-mail om det; se [Når ingen regel passer](/docs/notifications/index#når-ingen-regel-passer).

:::details Slå en alvorlighed fra med vilje
API'et kan gemme en fravalgsregel, med `isOptOut` sat og uden metode: du bliver så slet ikke tilkaldt for den slags tilkald og den alvorlighed, og intet træder i stedet. Rækken viser **Slået lyd fra – notifikationer er slået fra for denne regel**, og at slette den slår tilkaldene til igen. Indtil du sletter den, får en metode, du bekræfter senere, ingen regel der. En alvorlighed, der tilføjes senere, er også lydløs, når hver regel, du har på den fane, er et fravalg.
:::

:::details Slå reserven fra for et helt projekt
En Projektejer, eller en person med **Manage Billing**, kan sætte projektets `disableOnCallNotificationFallback` via API'et. Et tilkald, der ingen regel finder, bliver så ikke leveret, og dets log siger, at brugeren skal tilføje regler under **Brugerindstillinger → Sådan når man mig**.
:::

## En kollegas regler

Projektejere og Projektadministratorer kan se og ændre den samme side for alle i projektet: Under **Brugere** åbner de personen og derefter **Sådan når man mig** i sektionen **Vagt**. **Parathed**, lige ved siden af, viser, om hver alvorlighed når personen. Når en anden tilføjer, ændrer eller sletter dine regler, får du en e-mail om det, og hver ændring står i projektets revisionslog.

De kan også tilføje et nummer til sms eller opkald for en person under **Notifikationsmetoder** lige ved siden af. Kun ejeren kan bekræfte det, men administratoren af en selvhostet server kan lade et kald nå det før da: se [Bekræft teammedlemmers telefonnumre](/docs/self-hosted/twilio-integration#5-bekræft-teammedlemmers-telefonnumre). Nummeret kan så komme på et trin uden at vente, markeret **Ikke bekræftet**, hvor det vælges og i dets trin, og når ejeren bekræfter det, forsvinder markeringen, og de trin, der nævner det, forbliver, som de er. Med den indstilling slået fra, som den altid er på OneUptime Cloud, når et kald først et nummer, når det er bekræftet, og et trin, der stadig nævner et ubekræftet nummer, er også markeret **Ikke bekræftet**, med årsagen til, at det ikke sendes.

## Fejlfinding

:::details Min telefon forblev tavs ved et kritisk tilkald
Tjek, at reglens push er **Kritisk advarsel** og ikke **Normal**, og at **Kritiske advarsler** er slået til for telefonen under **Brugerindstillinger → Notifikationsmetoder**, på fanen **Push-notifikationer**.
:::

:::details Jeg bliver tilkaldt to gange for hver hændelse
Hver bekræftet metode har en regel for hver alvorlighed, sendt med det samme. Slet de regler, du ikke vil have, eller giv dem en ventetid. En hændelse i en episode kan tilkalde dig én gang for hændelsen og én gang for episoden, gennem to politikker.
:::

:::details Jeg fik en e-mail, selvom min regel siger sms
Tilkaldet fandt ingen regel for sin slags eller alvorlighed og faldt tilbage på dine gratis metoder: tilføj reglen på den rigtige fane og det rigtige kort. Eller e-mailen var en nyhed om noget, du ejer, og den følger **Notifikationsindstillinger**, ikke dine regler. Dine **Vagtlogs** viser kun tilkald.
:::

## Næste skridt

:::cards
- [Notifikationsmetoder](/docs/notifications/notification-methods): Tilføj og bekræft de metoder, dine regler peger på.
- [Eskaleringsregler](/docs/on-call/escalation-rules): Hvordan en vagtpolitik tilkalder folk, niveau for niveau.
- [Push-notifikationer](/docs/self-hosted/push-notifications): Kritiske advarsler, alarmlyde og gentagelser på telefoner.
- [Sådan når OneUptime dig](/docs/notifications/index): Hvordan metoder, regler og indstillinger hænger sammen.
:::
