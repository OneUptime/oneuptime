# Brugertilsidesættelser

Mens nogen er fraværende, sender en brugertilsidesættelse de tilkald, der ville nå dem, til den person, der dækker for dem, i et fastsat tidsrum. Er ingen valgt til at dække, springer den dem i stedet over: hver af deres vagter i en vagtplan går til den næste person i rotationen. Brug en til en ferie, en sygedag eller en byttet vagt.

:::cards
- [Sådan ændrer en tilsidesættelse et tilkald](#sådan-ændrer-en-tilsidesættelse-et-tilkald): Hvem der tilkaldes i stedet, og hvornår.
- [Tilføj en tilsidesættelse](#tilføj-en-tilsidesættelse): Hvem der er fraværende, hvem der dækker, fra hvornår og til hvornår.
- [Rediger en tilsidesættelse](#rediger-en-tilsidesættelse): Skift, hvem der dækker, eller hvornår den starter og slutter.
- [Afslut en tilsidesættelse tidligere](#afslut-en-tilsidesættelse-tidligere): Få nogen tilbage, før tilsidesættelsen slutter.
- [Én vagtplan, én politik eller alle](#én-vagtplan-én-politik-eller-alle): Hvor du tilføjer en tilsidesættelse, og hvilken der vinder.
- [Andre måder at tilføje en på](#andre-måder-at-tilføje-en-på): Fra en vagtplan og fra dine kommende vagter.
:::

## Sådan ændrer en tilsidesættelse et tilkald

```mermaid title="Hvad en tilsidesættelse gør ved et tilkald"
flowchart TB
    page["En regel tilkalder<br/>nogen"] --> away{"Har de en aktiv<br/>tilsidesættelse?"}
    away -->|"Nej"| them["De tilkaldes"]
    away -->|"Ja"| cover{"Nævner den,<br/>hvem der dækker?"}
    cover -->|"Ja"| covering["Den, der dækker,<br/>tilkaldes i stedet"]
    cover -->|"Nej"| skip["De springes over"]
```

Mens en tilsidesættelse gælder, fra dens start til dens slutning:

- Står der nogen under **Hvem dækker?**, får den person alle den fraværende persons tilkald fra alle vagtplaner, teams og regler, tilsidesættelsen gælder for. Tilkaldet når dem, som deres »Sådan når man mig« siger.
- Er der ingen til at dække, springes personen over. I en vagtplan går hver af deres vagter til den næste person i rotationen, som ikke er fraværende; er alle i et lag fraværende, overtager lagene under det. En regel, der nævner dem direkte eller via et team, tilkalder dem heller ikke, medmindre tilsidesættelsen kun er for én vagtplan. Politikkens kørsel viser, at de er fraværende, og til hvornår.
- Tilsidesættelser kædes ikke sammen. Er den, der dækker, også fraværende, er det stadig dem, der tilkaldes for den person, de dækker for.
- En, der er inviteret, men endnu ikke er blevet medlem af projektet, kan vælges under **Hvem dækker?**, men intet tilkalder vedkommende, før invitationen er accepteret, så indtil da har den fraværende person stadig vagt og tilkaldes fortsat. Formularen siger det, så snart du vælger vedkommende, og det gør linjen, som politikkens kanaler og feed får, også: "🔁 Added an override on Payments: Ivy covers for @ana from Mon at 9:00 AM to Fri at 5:00 PM, but Ivy hasn't joined the project yet, so @ana is still paged until they do." Når en af den fraværende persons vagter begynder, eller tilsidesættelsen begynder under en vagt, får personen at vide, at vedkommende har vagt, og hvorfor. Bliver Ivy medlem under vagten, overtager Ivy den, og begge får det at vide.

Når tilsidesættelsen slutter, er tilkaldene deres igen. **Tidslinje for vagtplaner**, en vagtplans lag og kalenderfeedsene viser alle, hvem der har hver dækket vagt.

## Tilføj en tilsidesættelse

:::steps
### Åbn tilsidesættelserne

For at dække for nogen i én vagtplan skal du åbne vagtplanens side **Tilsidesættelser** og klikke på **Tilføj tilsidesættelse**. For at dække for dem i alle vagtpolitikker skal du gå til **Vagt → Vagtplaner → Brugertilsidesættelser**; for at dække for dem i én politik skal du gå til politikkens egen side **Brugertilsidesættelser**, under **Avanceret**. Klik dér på **Tilføj Brugertilsidesættelse**.

### Angiv, hvor den gælder

På en vagtplans side starter **Gælder for** på **Denne vagtplan**: tilsidesættelsen ændrer, hvem der har vagt i den vagtplan, uanset hvilke politikker der bruger den. Ingen anden vagtplan ændres. Vælg **Alle politikker** for en, der er helt fraværende. Vælg en af de politikker, der bruger vagtplanen, hvis det kun gælder tilkaldene fra den politik. De to sider **Brugertilsidesættelser** spørger ikke om det: tilsidesættelserne dér gælder for alle politikker eller for den politik, siden hører til.

### Angiv, hvem der er fraværende

**Hvem er fraværende?** starter med dig, fordi det oftest er din egen fritid, der skal registreres. Vælg en anden for at finde dækning for dem.

### Angiv, hvem der dækker

Lad **Hvem dækker?** stå på **Næste person i rotationen** for at springe dem over, eller vælg den kollega, der overtager alle deres tilkald. Den fraværende person tilbydes ikke.

### Indstil tidspunktet

**Starter** er nu, medmindre du vælger et andet tidspunkt. Sæt **Slutter** til, når de er tilbage: det skal ligge efter starten. Klik på **Tilføj Brugertilsidesættelse**.
:::

Hver tilsidesættelse er en række: **Fraværende**, **Dækket af**, **Starter** og **Slutter**, filtreret efter start og slutning. **Dækket af** viser **Næste person i rotationen** ved et overspring. En vagtplans side **Tilsidesættelser** viser alle tilsidesættelser, der ændrer, hvem der har vagt i den, og **Gælder for** siger, hvilken vagtplan eller politik hver af dem er for, og hvad den ellers ændrer.

## Rediger en tilsidesættelse

Klik på **Rediger** i en tilsidesættelses række, på en vagtplans side **Tilsidesættelser**, på en af de to sider **Brugertilsidesættelser** eller i listen over brugertilsidesættelser på vagtplanens side **Lag**. Formularen åbner med tilsidesættelsen, som den blev gemt: ret den, og klik på **Gem ændringer**.

- **Hvem dækker?** kan ændres, indtil tilsidesættelsen slutter. Sæt den tilbage til **Næste person i rotationen** for i stedet at springe personen over.
- **Starter** kan flyttes, indtil tilsidesættelsen starter, og bliver derefter, som den er. **Slutter** kan flyttes, indtil tilsidesættelsen slutter: brug **Afslut nu** for at afslutte den nu. Ingen af dem kan flyttes til fortiden.
- **Hvem er fraværende?** kan ikke ændres, og du kan heller ikke ændre, hvor tilsidesættelsen gælder. Tilføj i begge tilfælde en ny tilsidesættelse.

En tilsidesættelse, der er slut, kan ikke længere ændres: dens **Rediger** er låst og siger hvorfor. OneUptime-mobilappen redigerer tilsidesættelser efter de samme regler.

## Afslut en tilsidesættelse tidligere

For at få nogen tilbage, før tilsidesættelsen slutter, skal du klikke på **Afslut nu**: i menuen på tilsidesættelsens række på en vagtplans side **Tilsidesættelser** eller på en af de to sider **Brugertilsidesættelser**, ved siden af den i listen over brugertilsidesættelser på vagtplanens side **Lag** eller under **Slutter** i dens redigeringsformular. Den spørger først og siger, hvad der sker med den resterende tid: den, der dækker, holder op med at dække for personen, eller personen springes ikke længere over, og fra da af er tilkaldene deres igen. Tilsidesættelsen slutter derefter med det samme.

**Afslut nu** tilbydes kun, mens en tilsidesættelse er i gang: en, der ikke er startet endnu, har intet at afslutte, så slet den i stedet. Mobilappen afslutter en igangværende tilsidesættelse på samme måde.

## Én vagtplan, én politik eller alle

| Tilføjet under | Kort | Gælder for |
| --- | --- | --- |
| En vagtplans **Tilsidesættelser** | **Tilsidesættelser** | Kun den vagtplan, uanset hvilke politikker der bruger den |
| **Vagt → Vagtplaner → Brugertilsidesættelser** | **Globale brugertilsidesættelser** | Alle vagtpolitikker i projektet, i alle vagtplaner |
| En politiks **Brugertilsidesættelser** | **Vagtpolitikkens brugertilsidesættelser** | Kun den politik, i alle vagtplaner, den bruger |

En tilsidesættelse i en vagtplan hører til vagtplanen: alle politikker, der bruger vagtplanen, følger tilsidesættelsen, også en, der først begynder at bruge vagtplanen senere. Tilsidesættelsen ændrer kun, hvem der har vagt dér, så en regel, der nævner personen direkte eller via et team, tilkalder stadig personen. For at dække én vagt i én vagtplan skal du tilføje tilsidesættelsen dér: en politiks egen tilsidesættelse ændrer alle de vagtplaner, politikken bruger.

To tilsidesættelser for den samme person må ikke overlappe i den samme vagtplan eller i den samme politik, heller ikke når begge er globale. Formularen og **Spring over indtil…** i en vagtplans lag siger det ved siden af tidspunkterne, så snart de er valgt, med **Rediger den tilsidesættelse** for i stedet at ændre den anden. Den ene kan slutte, når den næste starter.

En snævrere tilsidesættelse må overlappe en bredere, og mens begge gælder, bruges den snævreste: først vagtplanens egen, derefter politikkens egen, når tilkaldet kommer fra en politik, og til sidst en global. Formularen siger det. Et tilkald uden en politik, fra en arbejdsgang eller fra chat, følger ingen politiks tilsidesættelser.

Tilsidesættelser, der allerede overlappede før denne regel, forbliver som de er. Begge er markeret med **Overlapper**, som siger, hvilken der bruges: en, der nævner, hvem der dækker, før et overspring, derefter den, der starter først, derefter den, der blev tilføjet først. Begge kan stadig forkortes eller afsluttes med **Afslut nu**: kun en ændring, der tilføjer tid, er omfattet af reglen.

## Andre måder at tilføje en på

- Fra en vagtplan: Fold et lag ud på vagtplanens side **Lag**, og klik på **Spring over indtil…** ved siden af en person. Det åbner den samme formular for den vagtplan, med personen som fraværende og rotationen som den, der dækker. Se [Når nogen er fraværende](/docs/on-call/schedules#når-nogen-er-fraværende).
- Fra dine kommende vagter: **Find afløser** på en af dine vagter, under **Brugerindstillinger → Profil og kalender → Kalenderfeed**, åbner formularen for vagtens vagtplan, med dig som fraværende i vagtens tidsrum, så kun **Hvem dækker?** er tilbage. Se [Kommende vagter og afløsning](/docs/on-call/calendar-feeds#kommende-vagter-og-afløsning).

Når nogen forlader projektet, slettes hver tilsidesættelse, der nævner dem og ikke er slut endnu, på begge sider.

## Hvem der må tilføje tilsidesættelser

**Projektejer**, **Projektadministrator**, **Projektmedlem**, **Vagtadministrator** og **Vagtmedlem** må tilføje, redigere og slette tilsidesættelser; **Seer** og **Vagtseer** må se dem. I en brugerdefineret rolle hedder tilladelserne **Create On-Call Policy User Override**, **Edit On-Call Policy User Override**, **Delete On-Call Policy User Override** og **Read On-Call Policy User Override**. På **Tidslinje for vagtplaner** ser kun folk, der må læse tilsidesættelser, hvis vagt der dækkes.

En tilsidesættelse i en vagtplan eller i en politik følger vagtplanens eller politikkens omfang. Giv et team **Vagtmedlem** begrænset til det, teamet ejer, eller til dets label, så tilføjer, redigerer og sletter dets medlemmer kun tilsidesættelser i de vagtplaner og politikker. En global tilsidesættelse gælder for alle politikker, også et andet teams, så det at tilføje, redigere eller slette en kræver tilladelsen til tilsidesættelser over hele projektet. Med en snævrere tilladelse er **Tilføj Brugertilsidesættelse**, **Rediger**, **Afslut nu** og **Slet** under **Vagt → Vagtplaner → Brugertilsidesættelser** låst og siger hvorfor. En vagtplans side **Tilsidesættelser**, **Spring over indtil…** i dens lag, **Find afløser** på dine kommende vagter og afløsningen i mobilappen tilbyder kun det, du må tilføje tilsidesættelser på: vagtplanen eller de politikker, der bruger den. Hvor du ikke må på nogen af dem, er de låst og siger hvorfor. Det samme gælder for API'et: en tilsidesættelse, der hverken har et `onCallDutyPolicyScheduleId` eller et `onCallDutyPolicyId`, afvises for en tilladelse begrænset til labels eller til det, et team ejer.

Vil du lade et team ordne dækning kun blandt sine egne folk, så giv det **Manage On-Call Policy User Overrides for Own Team**, direkte eller gennem en brugerdefineret rolle. Dets medlemmer tilføjer, redigerer og sletter så kun tilsidesættelser, når den fraværende person og den person, der dækker, hver især er på et af deres teams, der har fået tilladelsen; deres andre teams tæller ikke. **Hvem er fraværende?** og **Hvem dækker?** viser kun folkene på de teams og siger hvorfor, og **Rediger**, **Afslut nu** og **Slet** er låst og siger hvorfor på en tilsidesættelse, der nævner andre. **Spring over indtil…** i en vagtplans lag er låst ud for alle andre og siger hvorfor, og mobilappen viser og låser på samme måde. For at se tilsidesættelserne skal de stadig have **Read On-Call Policy User Override** eller en rolle, der har den, som **Vagtseer**. API'et, Terraform og mobilappen holdes til samme regel; en API-nøgle er ikke på noget team og når ingen med den. Den, der også har **Vagtmedlem** eller en anden tilladelse, der når alle, begrænses ikke af den.

I OneUptime Cloud kræver brugertilsidesættelser abonnementet **Growth**.

## API

Brugertilsidesættelser er ressourcen `/api/on-call-duty-policy-user-override`:

| Felt | Hvad det indeholder |
| --- | --- |
| `overrideUserId` | Den person, der er fraværende. Påkrævet. |
| `routeAlertsToUserId` | Den person, der dækker. Udelad det for i stedet at springe personen over. |
| `startsAt`, `endsAt` | Hvornår tilsidesættelsen starter og slutter. Begge er påkrævet, og slutningen ligger efter starten. |
| `onCallDutyPolicyScheduleId` | Den vagtplan, den gælder for, uanset hvilke politikker der bruger vagtplanen. Angiv enten en vagtplan eller en politik, ikke begge. |
| `onCallDutyPolicyId` | Den politik, den gælder for. Udelad både vagtplanen og politikken for en global tilsidesættelse. |

```bash
curl -X POST https://oneuptime.com/api/on-call-duty-policy-user-override \
  -H "apikey: $ONEUPTIME_API_KEY" \
  -H "Content-Type: application/json" \
  -d '{
    "data": {
      "projectId": "<project-id>",
      "overrideUserId": "<away-user-id>",
      "routeAlertsToUserId": "<cover-user-id>",
      "startsAt": "2026-12-22T09:00:00Z",
      "endsAt": "2027-01-05T09:00:00Z"
    }
  }'
```

En tilsidesættelse, hvor den fraværende person og den, der dækker, er den samme, afvises, og det samme gør en, der slutter, før den starter, eller en, der angiver både en vagtplan og en politik. Det samme gør en, der overlapper en anden tilsidesættelse for den samme person i den samme vagtplan, i den samme politik, eller når begge er globale: afvisningen nævner den, den overlapper.

En tilsidesættelse i en vagtplan har intet `onCallDutyPolicyId`, og det har en global heller ikke. For kun at få de globale skal du bede om dem, der hverken har et `onCallDutyPolicyId` eller et `onCallDutyPolicyScheduleId`.

For at ændre en tilsidesættelse skal du sende `PUT /api/on-call-duty-policy-user-override/<override-id>` med de felter, der skal ændres, i `data`: `routeAlertsToUserId` (`null` for i stedet at springe personen over), `startsAt` og `endsAt`. `overrideUserId`, `onCallDutyPolicyScheduleId` og `onCallDutyPolicyId` kan ikke ændres. En tilsidesættelse, der er slut, kan ikke ændres, det kan starten på en, der er startet, heller ikke, og et tidspunkt, der ændres, kan ikke flyttes til fortiden.

For at afslutte en igangværende tilsidesættelse skal du sende `POST /api/on-call-duty-policy-user-override/<override-id>/end-now`. Den slutter efter serverens ur, og svaret giver dens nye `endsAt`. En, der ikke er startet endnu, eller som allerede er slut, afvises.

## Fejlfinding

:::details Personen på ferie blev stadig tilkaldt
Tjek, hvor tilsidesættelsen gælder. Er den for én vagtplan, dækker den kun personens vagter i den vagtplan; er den på en politiks side **Brugertilsidesættelser**, dækker den kun den politik. Andre vagtplaner og politikker tilkalder så stadig personen: tilføj den under **Vagt → Vagtplaner → Brugertilsidesættelser** for at dække for personen overalt. Tjek også **Starter** og **Slutter**: tidspunkter vises i din tidszone.
:::

:::details Dækning i én vagtplan ændrede også en anden
Tilsidesættelsen hørte til en politik eller var global, og begge slags ændrer alle de vagtplaner, de når. Slet den, eller afslut den med **Afslut nu**, og tilføj en på vagtplanens side **Tilsidesættelser**, hvor **Gælder for** starter på **Denne vagtplan**.
:::

:::details Den, der dækker, blev heller ikke tilkaldt
De nås via deres »Sådan når man mig« og deres bekræftede metoder. Slå dem op under **Vagt → Parathed**, og tjek kørslen i politikkens **Udførelseslogs**.
:::

:::details Jeg kan ikke tilføje en tilsidesættelse
Det kræver en af rollerne ovenfor og, i OneUptime Cloud, abonnementet **Growth**. En global tilsidesættelse kræver rollen over hele projektet: er dit teams rolle begrænset til det, teamet ejer, eller til nogle labels, så tilføj tilsidesættelsen på vagtplanens side **Tilsidesættelser** eller på politikkens egen side **Brugertilsidesættelser**. **Spring over indtil…**, **Find afløser** og mobilappen tilbyder så kun den vagtplan og de politikker, du må tilføje tilsidesættelser på, og er låst, hvor du ikke må på nogen af dem.
:::

:::details En tilsidesættelse kan ikke gemmes, fordi den overlapper en anden
Personen har allerede en tilsidesættelse på nogle af de tidspunkter: i den samme vagtplan, i den samme politik, eller en global, når denne også er global. Klik på **Rediger den tilsidesættelse** under **Slutter** for i stedet at ændre den, eller vælg tidspunkter, der ikke overlapper den.
:::

## Næste trin

:::cards
- [Vagtplaner](/docs/on-call/schedules): Rotationer, lag og at springe nogen over i et lag.
- [Tidslinje for vagtplaner](/docs/on-call/schedule-timeline): Se hver dækket vagt på tværs af alle vagtplaner.
- [Kalenderfeeds](/docs/on-call/calendar-feeds): Find en afløser til en af dine egne vagter.
:::
