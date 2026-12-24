# Maler og gjentakende hendelser

En mal for planlagt vedlikehold lagrer en hendelse du ofte planlegger: tittelen og beskrivelsen, monitorene den setter på pause, statussidene den vises på, og hvem som får beskjed. Bruk en til å fylle ut skjemaet med ett klikk, eller gjør den gjentakende, slik at OneUptime planlegger hendelsen for deg hver uke, hver måned eller med et hvilket som helst intervall du velger.

:::cards
- [Opprett en mal](#opprett-en-mal): Trinnene i skjemaet, med et navn først og en tidsplan til slutt.
- [Bruk en mal](#bruk-en-mal): Fyll ut en ny hendelse fra den.
- [Gjentakende hendelser](#gjentakende-hendelser): La OneUptime planlegge hendelsen av seg selv.
- [Endre eller stopp en mal](#endre-eller-stopp-en-mal): Rediger den, sett tidsplanen på pause, eller slett den.
:::

## Slik fungerer det

En mal er et utgangspunkt. En hendelse som er opprettet fra den, er en kopi med egne verdier: endrer du malen senere, endres bare hendelsene som opprettes etter det.

```mermaid title="To måter en mal blir til en hendelse på"
flowchart TB
    template["En mal i<br/>Vedlikeholdsmaler"] --> byhand["Opprett fra mal<br/>fyller ut skjemaet"]
    template --> schedule["Gjentakende hendelse på<br/>sjekkes hvert minutt"]
    byhand --> event["En ny hendelse<br/>i Planlagt"]
    schedule --> event
```

## Før du begynner

- **Abonnementet ditt.** På OneUptime Cloud krever maler abonnementet **Growth** eller høyere.
- **Rollen din.** Å opprette en mal krever **Prosjekteier**, **Prosjektadministrator**, **Prosjektmedlem**, **Vedlikeholdsadministrator** eller **Vedlikeholdsmedlem**, eller en egendefinert rolle som kan opprette maler for planlagt vedlikehold.

## Opprett en mal

:::steps
### Åpne malene

Gå til **Planlagt vedlikehold → Innstillinger → Vedlikeholdsmaler**. **Innstillinger** starter sammenslått i sidemenyen: utvid den først. Klikk på **Opprett Mal for planlagt vedlikehold**.

### Gi malen et navn

Under **Malinformasjon** gir du den et **Malnavn** og eventuelt en **Malbeskrivelse**, slik at teamet ditt vet når den skal brukes.

### Beskriv hendelsen

Under **Detaljer om vedlikehold** fyller du ut **Tittel** og **Beskrivelse** som hver hendelse fra den starter med. **Eiere** og **Etiketter** venter under **Flere felt**.

### Velg hva den berører

Under **Berørte ressurser** velger du **Monitorer**, **Endre monitorstatus til** for dem, eventuelle **Andre berørte ressurser**, statussidene under **Vis hendelse på disse statussidene** og **Varslinger til abonnenter**.

### Bestem om den gjentas

Under **Gjentakende** lar du **Gjentakende hendelse** være av for en mal du bruker manuelt, eller slår den på, velger hvor ofte den gjentas og dens **Tidssone**, og angir tidspunktene for den første hendelsen under **Første hendelse**. Klikk på **Neste** for å se gjennom oversikten, og opprett deretter malen.
:::

En mal spør om **Endre monitorstatus til** selv når den ikke nevner noen monitorer: statusen gjelder også monitorene du legger til når du planlegger en hendelse fra den. Under **Andre berørte ressurser** tar en mal de samme ressursene som en vedlikeholdshendelse: verter, klynger, databaser, skyressurser, nettverkssteder, tjenester med mer.

## Hva en mal fyller ut

| Del av hendelsen                                  | Opprett fra mal                      | En gjentakende hendelse         |
| ------------------------------------------------- | ------------------------------------ | ------------------------------- |
| **Tittel** og **Beskrivelse**                     | Utfylt, og du kan endre dem          | Kopiert                         |
| **Monitorer** og **Endre monitorstatus til**  | Utfylt                               | Kopiert                         |
| **Andre berørte ressurser**                       | Utfylt                               | Kopiert                         |
| Statussidene og **Varslinger til abonnenter**        | Utfylt                               | Kopiert                         |
| **Eiere** og **Etiketter**                        | Utfylt                               | Kopiert                         |
| **Begynner den** og **Slutter den**               | Neste hele time, i én time           | Beregnet ut fra tidsplanen      |

## Bruk en mal

:::steps
### Velg malen

På **Planlagt vedlikehold → Alle vedlikeholdshendelser** klikker du på **Opprett fra mal** og velger en mal under **Velg mal for planlagt vedlikehold**.

### Sjekk skjemaet

Klikk på **Opprett fra mal**. Skjemaet åpnes med svarene fra malen allerede utfylt. Still inn vinduet, og endre det denne hendelsen trenger.

### Opprett hendelsen

Gå gjennom trinnene med **Neste**, og klikk deretter på **Opprett vedlikeholdshendelse** i gjennomgangen.
:::

Når prosjektet ikke har noen mal ennå, sier **Opprett fra mal** det og lenker til **Vedlikeholdsmaler**.

## Gjentakende hendelser

En gjentakende mal oppretter hendelsen etter en tidsplan. Du angir hvor ofte den gjentas, hvilken tidssone den holder seg til, og når den første hendelsen opprettes, når den starter og når den slutter; hver senere hendelse er den første flyttet hele intervaller frem i kalenderen til den tidssonen, på de samme klokkeslettene.

| Felt                                                   | Hva det betyr                                                                                       |
| ------------------------------------------------------ | --------------------------------------------------------------------------------------------------- |
| **Gjentakende hendelse**                               | Slår på tidsplanen.                                                                                 |
| **Hvor ofte vil du at denne hendelsen skal gjenta seg?** | Et tall og en enhet: timer, dager, uker, måneder eller år.                                        |
| **Tidssone**                             | Tidssonen hendelsene holder klokkeslettet sitt i. En ny mal starter med din.                        |
| **Første hendelse planlagt til**                       | Når OneUptime oppretter den første hendelsen, og dermed når abonnentene får vite at den er planlagt. |
| **Første hendelse starter**                            | Når den første hendelsen starter.                                                                   |
| **Første hendelse slutter**                            | Når den første hendelsen slutter.                                                                   |

De tre første står i trinnet **Gjentakende**. Tidspunktene for den første hendelsen står i trinnet **Første hendelse**, som vises når **Gjentakende hendelse** er slått på.

For eksempel et ukentlig vindu der den første hendelsen opprettes en mandag for lørdagen etter:

| Hendelse     | Opprettet          | Starter            | Slutter            |
| ------------ | ------------------ | ------------------ | ------------------ |
| Den første   | `2030-06-03 09:00` | `2030-06-08 02:00` | `2030-06-08 04:00` |
| Den andre    | `2030-06-10 09:00` | `2030-06-15 02:00` | `2030-06-15 04:00` |

Hver hendelse holder klokkeslettene til den første hendelsen i malens tidssone, også når klokken stilles om for sommertid: et vindu fra 02:00 til 04:00 i Berlin er der fra 02:00 til 04:00 både om sommeren og om vinteren. Noen dager blir slik:

- **En dag måneden ikke har.** En månedlig hendelse den 29., 30. eller 31. faller på den siste dagen i en kortere måned, for eksempel 30. april eller 28. februar, og igjen på sin egen dag i månedene som har den. En årlig hendelse 29. februar faller på 28. februar i andre år.
- **Natten klokken stilles frem.** Et tidspunkt som ikke finnes den natten, for eksempel 02:30 når 02:00 hopper til 03:00, flyttes frem med hoppet, til 03:30. En hendelse der starten dermed flyttes forbi slutten, beholder lengden til den første hendelsen.
- **Natten klokken stilles tilbake.** Et tidspunkt som inntreffer to ganger den natten, for eksempel 01:30 i New York, er det første av de to.
- **Med noen timers mellomrom.** Timer telles etter hvert som de går, så en mal som gjentas med noen timers mellomrom, flytter seg en time på klokken når den stilles om.
- **En tidssone uten sommertid.** En tidssone som ikke lenger stiller klokken, for eksempel British Columbias (America/Vancouver) siden november 2026, holder samme forskyvning, så ingenting flytter seg.

En mal som ble opprettet før maler hadde en tidssone, viser **UTC**, tidssonen hendelsene ble beregnet i frem til da. Velg tidssonen tidspunktene var ment i, så holder hver hendelse fra neste hendelse klokkeslettet til den første hendelsen der.

Sett **Første hendelse planlagt til** så langt før starten som du vil at kundene dine skal høre om arbeidet. Alle tre tidspunktene må ligge i fremtiden når du oppretter malen, hendelsen må opprettes før den starter og slutter, og den må starte før den slutter; skjemaet sier hvilken regel et tidspunkt bryter.

En jobb sjekker de gjentakende malene hvert minutt. Når det neste tidspunktet til en mal kommer, oppretter den hendelsen og flytter tidspunktet frem til tidsplanens neste hendelse. Har serveren vært nede en stund, oppretter jobben alle hendelsene den gikk glipp av, og som ikke er over ennå. Mallisten viser det tidspunktet i kolonnen **Gjentakende hendelse**, og **Nei** for en mal som ikke gjentas. En hendelse som er opprettet fra tidsplanen, er som alle andre: reglene kjører, eierne legges til, og abonnentene får vite at den er planlagt.

## Endre eller stopp en mal

Åpne en mal fra listen for å se siden dens:

- **Maldetaljer for planlagt vedlikehold** viser hva nye hendelser starter med. **Rediger** går gjennom **Malinformasjon**, **Detaljer om vedlikehold**, **Statussider** og **Gjentakende**, og deretter **Første hendelse** for en mal som gjentas.
- **Berørte ressurser** rommer **Monitorer**, deres **Endre monitorstatus til** og **Andre berørte ressurser**, med sin egen **Rediger**.
- **Eiere** viser personene og teamene som eier hver hendelse som planlegges fra den.

Endringer gjelder hendelsene som opprettes etter at du har lagret dem; hendelser som allerede er opprettet, beholder sine egne verdier. For å stoppe en tidsplan slår du av **Gjentakende hendelse** under **Rediger**, eller sletter malen. En mal som er slått av, beholder tidsplanen sin: slår du den på igjen, fortsetter den ved tidsplanens neste tidspunkt og hopper over tidspunktene den var av. Sletter du en mal, blir hendelsene den har opprettet, værende.

## Feilsøking

:::details Når en gjentakende mal opprettes, står det at et tidspunkt må ligge i fremtiden
Alle tre første tidspunktene må ligge etter nå når du oppretter den. Flytt dem frem: tidsplanen fortsetter deretter fra den første hendelsen.
:::

:::details En gjentakende mal opprettet ingen hendelse
Sjekk at **Gjentakende hendelse** fortsatt er på, og se på tidspunktet i kolonnen **Gjentakende hendelse** i listen: hendelsen opprettes da, ikke ved starten. Jobben kjører hvert minutt, så gi den et minutt.

Sier listen og siden til malen at en hendelse skulle ha blitt opprettet, men at det ikke har skjedd ennå, kunne ikke OneUptime opprette den. OneUptime prøver igjen hvert minutt til hendelsen er opprettet eller sluttidspunktet er passert, og går så videre til den neste. På en selvhostet OneUptime sier serverens logg hvorfor.
:::

:::details Hendelser fra en gjentakende mal kommer en time for tidlig eller for sent etter at klokken er stilt om
Åpne malen og sjekk **Tidssone**: hendelsene holder klokkeslettet til den første hendelsen i den tidssonen. En mal som ble opprettet før maler hadde en tidssone, viser **UTC**: velg tidssonen tidspunktene var ment i. Hendelser som allerede er opprettet, beholder tidspunktene sine.
:::

:::details En hendelse fra en mal mangler en ressurs jeg valgte
Under **Andre berørte ressurser** tar en mal de samme ressurstypene som en vedlikeholdshendelse. Du kan også justere dem på selve hendelsen med **Rediger** på kortet **Berørte ressurser**.
:::

## Neste steg

:::cards
- [Opprett vedlikeholdshendelser](/docs/scheduled-maintenance/creating-events): Skjemaet en mal fyller ut.
- [Vedlikeholdstilstander](/docs/scheduled-maintenance/states): Hvordan hver hendelse går videre når den er opprettet.
- [Vedlikeholdsregler og innstillinger](/docs/scheduled-maintenance/settings): Gi hver ny hendelse eiere og etiketter automatisk.
- [Planlagt vedlikehold – Oversikt](/docs/scheduled-maintenance/index): Hvor maler passer inn i resten av vedlikeholdet.
:::
