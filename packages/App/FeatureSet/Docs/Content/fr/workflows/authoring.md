# Créer un flux de travail

Vous construisez un flux de travail dans son **Constructeur** : un canevas sur lequel vous ajoutez des blocs, les reliez et remplissez leurs paramètres. Cette page décrit la création d'un flux de travail, l'[ajout de blocs](#ajouter-des-blocs), leur [liaison](#relier-les-blocs) et leur [configuration](#configurer-un-bloc), le [passage de valeurs de l'un à l'autre](#utiliser-des-valeurs-des-blocs-précédents) et l'[activation du flux de travail](#lactiver).

Pour créer un flux de travail, ouvrez **Flux de travail** et cliquez sur **Créer un flux de travail**. La boîte de dialogue **Créer un flux de travail** vous demande d'abord comment commencer, puis un nom. Un modèle qui a besoin de paramètres propres, comme une URL de webhook Slack, vous les demande dans une étape de plus et les enregistre comme variables de flux de travail, pour que vous puissiez les changer plus tard sans modifier le flux de travail. Un modèle qui alerte des personnes demande aussi, dans cette étape, qui alerter, parmi les utilisateurs, les équipes, les plannings d'astreinte ou les politiques d'astreinte de votre projet.

Choisissez comment commencer :

- **Partir de zéro**, en haut de la boîte de dialogue, vous donne un canevas vide. La plupart des flux de travail commencent ici.
- **Ou partir d'un modèle** liste quelques modèles **Recommandés**. Pour les autres, choisissez une catégorie à côté du champ de recherche, comme **Incidents**, **Moniteurs** ou **Jira**, ou **Tous les modèles**, ou tapez dans **Rechercher des modèles…**. Chaque mot que vous tapez doit correspondre.

Cliquez sur un modèle pour voir ce qu'il fait : son déclencheur, les blocs qui le composent et les paramètres qu'il vous demandera. Cliquez ensuite sur **Utiliser ce modèle**, ou double-cliquez sur le modèle. Dans le champ de recherche, les flèches choisissent un modèle et **Entrée** l'utilise. `/` vous ramène au champ de recherche.

Les flux de travail sont créés désactivés, si bien que leur déclencheur ne les lance pas avant que vous les activiez. Un nouveau flux de travail s'ouvre dans le **Constructeur**, le canevas sur lequel vous le concevez.

Vous pouvez aussi décrire un flux de travail à Ask AI et le laisser le créer pour vous. Il trouve le déclencheur et les étapes, les configure et les relie, puis vous demande d'approuver le flux de travail avant de l'enregistrer. Un nouveau flux de travail démarre désactivé : lisez-le dans le Builder, renseignez les mots de passe, jetons ou URL de webhook qu'il vous a laissés, car Ask AI ne les demande jamais dans la conversation, puis activez-le vous-même. Ask AI peut modifier un flux de travail de la même façon. Depuis la page d'un flux de travail, « ce flux de travail » désigne celui-là. Il enregistre en votre nom : il ne peut donc faire que ce que vous pouvez faire dans le Builder, et le Builder affiche ses modifications dès qu'elles sont enregistrées. Si le flux de travail est enregistré pendant qu'une modification d'Ask AI attend votre approbation, par vous dans le Builder ou par quelqu'un d'autre, l'approuver conserve ce qui a été enregistré. Quand les deux modifications portent sur des étapes différentes, Ask AI fait sa modification par-dessus ce qui a été enregistré, et le dit. Quand elles touchent la même étape, rien n'est modifié : Ask AI indique que le flux de travail a changé et propose de nouveau sa modification sur le flux de travail tel qu'il est maintenant. Ask AI rédige une modification à partir du flux de travail tel qu'il l'a lu la dernière fois. Si le flux de travail a été enregistré depuis, et que la modification annulerait une partie de ce qui a été enregistré, la carte le dit avant que vous ne l'approuviez et nomme les étapes, par exemple « Cette modification annule ce qui a été enregistré après que l'IA a lu le flux de travail : Send Message to Slack. » Pour conserver ce qui a été enregistré, ignorez la modification et demandez à Ask AI de relire le flux de travail. Déplacer des cartes ne compte jamais, pas plus qu'un paramètre modifié sur une étape que la modification d'Ask AI laisse telle quelle. Si Ask AI n'a jamais lu les étapes du flux de travail, la carte le dit aussi. En Exécution automatique, où personne n'approuve les actions, Ask AI n'effectue pas une telle modification : il relit le flux de travail et apporte sa modification au flux de travail tel qu'il est maintenant.

## Le canevas

Un flux de travail parti de zéro s'ouvre avec un unique bloc en pointillés qui affiche **Choisissez ce qui démarre ce flux de travail**. Ce bloc est le point de départ : cliquez dessus pour choisir un déclencheur. Un flux de travail créé à partir d'un modèle s'ouvre avec ses blocs déjà en place.

Chaque flux de travail a exactement un **déclencheur**, en haut. Tout le reste est un **composant** qui fait quelque chose. Pour changer de déclencheur, supprimez-le : l'espace réservé en pointillés revient à sa place, et un clic dessus vous laisse en choisir un autre. Supprimer un bloc supprime aussi ses lignes ; reliez donc de nouveau le nouveau déclencheur au premier bloc.

Les modifications s'enregistrent automatiquement, un instant après que vous les avez faites. Une pastille dans la barre d'outils le signale : **Enregistrement…** pendant que la modification est en route, puis **Enregistré**. Si une modification n'a pas pu être enregistrée, la pastille affiche **Impossible d'enregistrer**, avec la raison quand vous la survolez, et **Réessayer** à côté. Vos modifications restent sur le canevas en attendant, et la prochaine modification que vous faites relance l'enregistrement. Si vous quittez la page avant qu'une modification soit enregistrée, une confirmation vous est d'abord demandée. Le canevas n'a pas de bouton d'enregistrement ni d'étape de publication séparée. Une erreur est enregistrée elle aussi : le Constructeur garde donc chaque modification, que vous pouvez reprendre. Voir [Annuler, rétablir et historique des versions](#annuler-rétablir-et-historique-des-versions).

Deux personnes peuvent avoir le même flux de travail ouvert. Si quelqu'un d'autre l'enregistre après que vous l'avez ouvert, dans un autre Constructeur ou par l'API, le Constructeur n'enregistre pas votre modification par-dessus la sienne : la pastille affiche **Non enregistré**, et une boîte de dialogue liste ce qui a changé. **Afficher leurs modifications** place leur version sur le canevas, et **Annuler** rétablit la vôtre. **Garder la mienne** enregistre votre version, et la leur reste dans l'historique des versions. Rien n'est perdu, quel que soit votre choix.

## Ajouter des blocs

| Pour ajouter           | Cliquez sur                                                 | Panneau qui s'ouvre           |
| ---------------------- | ----------------------------------------------------------- | ----------------------------- |
| Le déclencheur         | Le bloc d'espace réservé en pointillés, ou **Ajouter un déclencheur** dans la barre d'outils | **Ajouter un déclencheur**    |
| Tout autre bloc        | **Ajouter un composant**, dans la barre d'outils au-dessus du canevas | **Ajouter un composant** |

Le bouton de la barre d'outils affiche **Ajouter un déclencheur** tant que le flux de travail n'a pas de déclencheur, puis **Ajouter un composant** dès qu'il en a un.

Les deux panneaux s'ouvrent sur les blocs que la plupart des flux de travail utilisent, sous **Populaires**, suivis des autres blocs intégrés. Sous **Ressources OneUptime**, cliquez sur une ressource comme **Incident** pour voir ce que vous pouvez en faire ; **Parcourir toutes les ressources** les liste toutes. Ou cherchez : tapez quelques mots, comme `create incident`, et la meilleure correspondance vient en premier. Appuyez sur `/` pour aller au champ de recherche, sur les flèches pour parcourir les résultats et sur **Entrée** pour ajouter le bloc en surbrillance. Un clic sur un bloc l'ajoute.

Un nouveau bloc se place sous le bloc le plus bas du canevas, et un nouveau déclencheur prend la place du bloc en pointillés, en haut. Le nouveau bloc est sélectionné et, s'il atterrit hors de la vue, le canevas défile juste assez pour l'afficher. Ses paramètres ne s'ouvrent pas d'eux-mêmes : cliquez sur le bloc quand vous êtes prêt à le configurer. Tant que ses paramètres obligatoires ne sont pas remplis, il affiche **Click to set up**.

Faites glisser les blocs où vous voulez ; le canevas les aligne sur une grille au passage. Les positions des blocs sont enregistrées, si bien que la personne suivante voit la disposition que vous avez laissée.

## Ce qu'il y a sur un bloc

| Champ                                | Ce qu'il fait                                                                                                                                                                                                                                                                                                                       |
| ------------------------------------ | ----------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| **Identifiant** (sous **ID**)        | L'ID court affiché sur le bloc, comme `log-1`. C'est par lui que les autres blocs se réfèrent à celui-ci : le renommer casse donc toutes les références `{{local.components.…}}` qui le visent. Le titre du bloc est le nom propre du composant et ne peut pas être changé.                                                         |
| **Paramètres**                       | Ce dont le bloc a besoin pour faire son travail — une URL, un canal Slack, le corps d'un message. Les champs facultatifs portent la mention **(Optionnel)** ; tout le reste est obligatoire. Un interrupteur marche/arrêt n'a ni l'un ni l'autre, car il a toujours une valeur. Les paramètres moins utilisés sont repliés sous **Plus de champs**, dont l'en-tête les nomme et montre ceux qui sont renseignés. |
| **Entrée**                           | Le point sur le bord supérieur, où arrivent les lignes des blocs précédents. Les déclencheurs n'en ont pas : rien ne s'exécute avant eux.                                                                                                                                                                                            |
| **Sorties**                          | Les points le long du bord inférieur, étiquetés juste au-dessus, d'où partent les lignes vers les blocs suivants. Beaucoup de blocs ont des sorties **Succès** et **Erreur** séparées, pour que vous puissiez traiter les deux cas.                                                                                                  |

## Relier les blocs

Faites glisser depuis un point au bas d'un bloc jusqu'au point en haut du bloc suivant. La ligne que vous tracez décide de ce qui s'exécute ensuite.

- Si vous reliez depuis **Succès**, le bloc suivant ne s'exécute que si le précédent a réussi.
- Si vous reliez depuis **Erreur**, le bloc suivant ne s'exécute que si le précédent a échoué.
- Si vous ne reliez pas une sortie, ce chemin s'arrête simplement.

```mermaid title="Seule la sortie prise par un bloc mène quelque part"
flowchart TB
    hook["Webhook"] -->|"Out"| check{"Si / Sinon"}
    check -->|"Oui"| post["Appel d'API POST (JSON)"]
    check -->|"Non"| ends(["Rien n'est relié,<br/>l'exécution s'arrête"])
    post -->|"Succès"| slack["Envoyer un message à Slack"]
    post -->|"Erreur"| log["Journal"]
```

Vous pouvez relier une sortie à plusieurs blocs. Tous s'exécutent — mais l'un après l'autre, dans une seule file, pas en parallèle. Ne comptez pas sur l'ordre entre les branches, ni sur le fait qu'elles se chevauchent dans le temps.

Chaque bloc s'exécute au plus une fois par exécution. Une ligne qui mène à un bloc déjà exécuté — en remontant le canevas, ou depuis une seconde branche après que la première l'a atteint — arrête l'exécution avec une erreur : un flux de travail ne peut donc pas boucler.

## Configurer un bloc

Cliquez sur un bloc pour ouvrir ses paramètres dans une boîte de dialogue, ou atteignez-le avec **Tab** et appuyez sur **Entrée**. Remplissez les paramètres et cliquez sur **Enregistrer**.

Chaque paramètre a le champ dont sa valeur a besoin :

| Le paramètre contient                           | Vous obtenez                                                                         |
| ----------------------------------------------- | ------------------------------------------------------------------------------------ |
| Du texte : un message, un prompt, une valeur à journaliser | Une zone qui s'agrandit pendant la saisie. **Entrée** commence une nouvelle ligne. |
| Une valeur courte : une URL, un ID, un objet d'e-mail | Une seule ligne.                                                                 |
| Du code ou du HTML                              | Un éditeur de code.                                                                  |
| Du JSON                                         | Un éditeur JSON.                                                                     |
| Marche ou arrêt                                 | Un interrupteur, avec son nom à côté. Cliquez sur l'interrupteur ou sur son nom pour le basculer. |

La boîte de dialogue s'ouvre sur ce pour quoi vous êtes le plus probablement venu. Pour un déclencheur **Webhook**, c'est son URL, avec un bouton **Copier l'URL**, les méthodes qu'il accepte et un exemple de requête. Pour un déclencheur **Manuel**, c'est la façon dont le flux de travail est lancé. Tout autre bloc s'ouvre sur ses paramètres. Un bloc sans paramètres n'a pas de section **Paramètres** du tout.

En dessous, de haut en bas :

- **ID**, **Entrées** et **Sorties**, côte à côte — l'identifiant du bloc, d'où on l'atteint et ce qui s'exécute après lui.
- **Returns** — les données que ce bloc transmet aux étapes suivantes. Chaque valeur montre la référence exacte qui la lit, avec un bouton pour la copier.
- **Mode d'emploi** — ce que fait le bloc en une phrase, les étapes pour le configurer, un exemple à copier et les erreurs les plus courantes. L'exemple est construit à partir de votre flux de travail : il utilise l'ID de ce bloc, et les valeurs du déclencheur là où il insère des données dans un message. **En savoir plus** ouvre l'explication détaillée, et les liens mènent au guide complet. Chaque bloc en a un, et le bouton **Mode d'emploi** en haut de la boîte de dialogue y mène directement.

Le pied de la boîte de dialogue contient :

- **Supprimer** — retirer ce bloc. La boîte de dialogue demande d'abord confirmation et nomme le bloc par son type et son identifiant, par exemple **Send Email (send-email-2)**, pour que vous sachiez lequel de plusieurs blocs semblables disparaît.
- **Run just this step** — exécuter ce seul bloc, sans le reste du flux de travail. Les valeurs qu'il aurait lues dans d'autres étapes arrivent vides, et tout ce qu'il envoie, écrit ou supprime se produit réellement. Il saute toutes les conditions placées avant le bloc : seules les personnes qui peuvent modifier le flux de travail peuvent donc l'utiliser.

### Utiliser des valeurs des blocs précédents

La plupart des paramètres peuvent utiliser une valeur d'un bloc précédent ou une variable — c'est ainsi que les données circulent d'un bloc au suivant. Chacun de ces paramètres a un bouton **{ }** à son extrémité. Il ouvre la liste des valeurs que vous pouvez utiliser : chaque bloc précédent sous son nom, avec chacune des valeurs qu'il renvoie — son nom, ce qu'elle contient et son type —, puis les variables de votre flux de travail et vos variables globales. Cherchez dans la liste, choisissez une valeur à la souris ou avec les flèches et **Entrée**, et la valeur s'insère là où se trouve votre curseur.

Dans le paramètre, une valeur apparaît comme une puce, par exemple **Webhook › Request Body**. Survolez-la pour voir la référence qu'elle représente, `{{local.components.webhook-1.returnValues.request-body}}`, qui est ce qui est enregistré. Le curseur franchit une puce d'un seul coup, **Backspace** la supprime entièrement, et la copier copie la référence. Si vous connaissez la syntaxe, tapez plutôt `{{` : la même liste s'ouvre sous le paramètre et se réduit au fil de la saisie.

- **Les valeurs disponibles viennent d'abord, et les autres sont listées à part.** Le déclencheur et les blocs qui s'exécutent avant celui-ci sont proposés. Un bloc qui ne s'exécute avant celui-ci que lors de certaines exécutions — après une sortie d'un **Si / Sinon**, par exemple — le précise, car ses valeurs peuvent être vides ici. Un bloc qui s'exécute plus tard, ou sur une branche qui ne mène pas ici, est listé à la fin, replié et grisé, avec la raison, et ses valeurs ne peuvent pas être choisies. Tant qu'un bloc n'est pas relié, seules les valeurs du déclencheur sont listées, et la liste le précise.
- **Un enregistrement s'ouvre sur ses champs.** Un bloc Find One ou On Create renvoie un enregistrement entier. Choisissez-le pour voir ses champs : d'abord ceux que le bloc transmet, nommés dans son **Champs à transmettre**, puis, à part, ceux qu'il ne transmet pas et qui sont vides ici. Une valeur JSON ou un ensemble d'en-têtes s'ouvre sur une zone où vous tapez un chemin, comme `title` ou `alerts[0].status`.
- **Une fois qu'un bloc s'est exécuté, la liste sait ce que contiennent ses valeurs.** Chaque valeur indique ce qu'elle contenait lors de la dernière exécution — `"production"`, ou `3 fields` —, et une valeur JSON ou un ensemble d'en-têtes s'ouvre sur les champs qu'il avait, chacun avec son contenu. Depuis le **Corps de la requête** d'un Webhook, vous choisissez ainsi **incident.title** au lieu de taper un chemin. La recherche trouve aussi ces champs : tapez `title`, ou `{{` et le début d'un chemin. Les champs d'un enregistrement montrent aussi ce qu'ils contenaient. Les champs viennent de la dernière exécution : un champ qu'une requête ultérieure omet est donc vide dans cette exécution-là. Une valeur qui ressemble à un secret, comme un en-tête `Authorization`, un jeton ou un mot de passe, est listée sans ce qu'elle contenait.
- **Un Webhook qui n'a encore reçu aucune requête le dit** en haut de ses valeurs, avec **Copier la requête de test** : une commande `curl` qui envoie `{"message": "Hello"}` à l'URL de webhook du flux de travail. Lancez-la dans un terminal pendant que la liste est ouverte : les champs de la requête y apparaissent dès que l'exécution qu'elle déclenche est terminée, en général en quelques secondes. Seules les personnes qui peuvent voir l'URL du webhook ont ce bouton. Tant que le flux de travail est désactivé, son URL refuse les requêtes : la liste propose alors **Tester avec « Exécuter le flux de travail »** à la place, et les champs de la requête que vous envoyez de là apparaissent de la même façon. Un déclencheur E-mail entrant qui n'a encore reçu aucun e-mail le dit au même endroit ; envoyez un e-mail à son adresse, et ses en-têtes et ses pièces jointes apparaissent de la même façon.
- **Les éditeurs de code ont Insert value dans leur barre d'outils.** En JSON, il ajoute les guillemets dont une valeur a besoin à l'intérieur d'un document. **Exécuter du JavaScript personnalisé** lit les valeurs via ses **Arguments** : son code n'a donc pas de sélecteur.
- **Les nombres, mots de passe, interrupteurs et dates gardent leur propre contrôle,** avec **{ }** à côté. Une valeur choisie remplace le contrôle, et **abc** revient à la saisie.

Une puce devient orange quand ce qu'elle lit n'existe pas : un bloc renommé ou supprimé, une valeur que le bloc ne renvoie pas, un bloc qui s'exécute plus tard, un champ d'un enregistrement que son bloc ne transmet pas, ou une variable qui n'existe pas. Son info-bulle dit de quoi il s'agit. La syntaxe des références est décrite dans [Variables](/docs/workflows/variables).

## Vérifications pendant la construction

Le Constructeur vérifie tout le graphe à chaque modification et signale ce qu'il trouve dans une pastille de la barre d'outils. Cliquez sur la pastille pour ouvrir **Problèmes de ce flux de travail**, qui liste chaque problème et vous amène au bloc concerné. Sur le canevas, un bloc dont les paramètres obligatoires sont encore vides affiche **Click to set up**, et un bloc qui a un autre problème porte un badge dans son coin : rouge pour une erreur, orange pour un avertissement. Survolez le badge pour lire ce qui ne va pas.

Il repère les erreurs qui restent sinon invisibles jusqu'à ce qu'une exécution tourne mal :

- un flux de travail sans déclencheur ;
- deux blocs avec le même ID, ou un ID qui contient un point ;
- un bloc auquel rien n'est relié ;
- un paramètre obligatoire laissé vide ;
- du JSON mal formé ;
- des espaces à l'intérieur de `{{ }}` ;
- des références à une étape ou à une valeur de retour qui n'existe pas.

Une chose lui échappe : savoir si un nom de variable existe. Les paramètres d'un bloc, eux, le peuvent — une référence à une variable qui n'existe pas y apparaît comme une puce orange. Partout ailleurs, une variable renommée ne se voit que dans le journal de l'exécution.

## Votre premier flux de travail

Le plus rapide pour prendre le canevas en main est un flux de travail de deux blocs que vous lancez à la main :

:::steps
1. Cliquez sur le bloc d'espace réservé en pointillés, puis sur **Manuel** dans le panneau **Ajouter un déclencheur**.
2. Cliquez sur **Ajouter un composant**, puis sur **Journal** sous **Populaires**. Le nouveau bloc se place sous le déclencheur. Reliez le point **Exécuter** du déclencheur au point d'entrée du bloc Log, en dessous.
3. Cliquez sur le bloc Log, qui affiche **Click to set up**, et tapez `Hello from ` dans sa **Valeur**. Cliquez sur **{ }**, puis sur **JSON** sous **Manuel**. Le paramètre affiche **Manual › JSON** et enregistre `{{local.components.manual-1.returnValues.value}}`. `manual-1` est l'**Identifiant** du déclencheur, affiché sur le bloc déclencheur. Cliquez sur **Enregistrer**.
4. De retour dans le **Constructeur**, cliquez sur **Exécuter le flux de travail**, mettez `{ "name": "Ada" }` dans le champ **JSON**, cliquez sur **Exécuter le flux de travail manuellement** et confirmez avec **Exécuter**. Le flux de travail est toujours désactivé, et il n'a pas besoin d'être activé : une exécution que vous lancez vous-même est une **Exécution de test**.
5. Un panneau **Exécution du flux de travail** s'ouvre de lui-même et suit l'exécution. Il indique **Exécution de test** en haut, et le journal affiche `Value:` suivi de `Hello from` et du JSON que vous avez tapé.
:::

Ce cycle — ajouter, relier, configurer, exécuter, lire le journal — est la façon dont vous construirez chaque flux de travail.

> [!TIP]
> Le JSON saisi dans **Exécuter le flux de travail** arrive au déclencheur Manual sous forme de JSON. Pour en lire un champ, comme `name`, ajoutez le nom du champ à la référence : `{{local.components.manual-1.returnValues.value.name}}`. Une fois le flux de travail exécuté, le sélecteur de valeurs liste aussi les champs : ouvrez **JSON** sous **Manuel**.

## L'activer

Les nouveaux flux de travail démarrent désactivés, tout comme les flux de travail que vous dupliquez ou importez. La désactivation met en pause le déclencheur du flux de travail : rien ne le lance de lui-même, mais vous pouvez toujours le tester. Tant qu'un flux de travail est désactivé, le Constructeur l'indique au-dessus du canevas, avec un bouton **Activer le flux de travail**.

L'interrupteur **Activé** se trouve en haut du **Constructeur**, à côté de **Ajouter un composant** et de **Exécuter le flux de travail**. Il figure aussi sur la page **Vue d'ensemble** du flux de travail, dont la carte **Détails du flux de travail** montre l'état actuel par une pastille verte **Activé** ou grise **Désactivé** : cliquez sur **Modifier le flux de travail** et ouvrez **Plus de champs**. Seules les personnes qui peuvent modifier le flux de travail peuvent l'activer ou le désactiver ; les autres voient l'interrupteur grisé.

Tant qu'un flux de travail est désactivé, ce qui le lance décide s'il s'exécute :

| Lancé par                                                | Tant que le flux de travail est désactivé                                                                                                                                                         |
| -------------------------------------------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------ |
| Son déclencheur : une planification, un événement OneUptime ou un e-mail | Ignoré.                                                                                                                                                                      |
| **Exécuter le flux de travail** ou **Run just this step** | S'exécute, en tant qu'**Exécution de test**. Ses blocs s'exécutent pour de vrai : un message est vraiment envoyé et un enregistrement est vraiment modifié. L'exécution est marquée **Exécution de test** dans les listes d'exécutions et en haut de l'exécution, avec la personne qui l'a lancée. |
| Un appel à son URL de webhook                            | Refusé avec HTTP 400 et "This workflow is turned off, so its trigger can't start it. Turn it on with the Enabled switch at the top of its Builder, then try again."                                        |
| Le bloc **Exécuter un autre flux de travail** d'un autre flux de travail          | Ce bloc prend son chemin **Erreur**, et l'erreur nomme le flux de travail qu'il a appelé. C'est vrai aussi dans une exécution de test : un flux de travail qu'il appelle doit être activé. |

L'ordre est donc : le construire, le tester avec **Exécuter le flux de travail** tant qu'il est encore désactivé, lire le journal de l'exécution, et basculer **Activé** quand vous êtes prêt à ce que son déclencheur se produise. Pour tester un seul bloc sans exécuter l'ensemble, utilisez **Run just this step** dans les paramètres de ce bloc.

Pour mettre un flux de travail en pause sans le supprimer, désactivez **Activé**. Son déclencheur ne lance plus d'exécutions. Une exécution en cours se termine, mais une exécution lancée par son déclencheur qui attend sur un bloc **Pause** est annulée à son réveil et enregistrée comme une erreur. Une exécution de test continue.

## Mettre de l'ordre

- Faites glisser les blocs pour les déplacer. La disposition est enregistrée.
- Pour supprimer une ligne, faites glisser l'une de ses extrémités hors du point et déposez-la sur une zone vide du canevas.
- Pour supprimer un bloc, cliquez dessus et utilisez **Supprimer** au bas de sa boîte de dialogue de paramètres. Sélectionner un bloc ou une ligne et appuyer sur Retour arrière le supprime aussi.
- Impossible de dupliquer un seul bloc. **Dupliquer : Flux de travail** sur la page **Paramètres** du flux de travail copie le flux de travail, avec sa description et ses étiquettes. Ses variables, **Exécuter en tant que**, le secret du webhook et les propriétaires restent sur l'original. Le nom de la copie est prérempli, numéroté au-delà des flux de travail du projet ("Nightly Sync" est copié en "Nightly Sync 2"), et la copie s'ouvre, désactivée.
- Empilez les blocs de haut en bas pour qu'ils se lisent dans le sens où ils s'exécutent — les entrées sont sur le bord supérieur, les sorties sur le bord inférieur, si bien que le flux descend naturellement.

## Annuler, rétablir et historique des versions

Chaque modification que vous faites sur le canevas peut être reprise, même si elle a été enregistrée aussitôt.

- **Annuler** et **Rétablir** se trouvent au début de la barre d'outils. Survolez l'un ou l'autre pour voir ce qu'il reprendrait ou referait, et de quel bloc il s'agit. Chaque modification s'annule en une fois : ajouter, supprimer ou déplacer un bloc, relier deux blocs ou les délier, et enregistrer les paramètres d'un bloc. Faire glisser un bloc est une seule modification, quelle que soit la distance parcourue.
- Le clavier fonctionne aussi : ⌘Z sur un Mac, ou Ctrl+Z, annule, et ⇧⌘Z, Ctrl+Shift+Z ou Ctrl+Y rétablit. Pendant que vous tapez dans un champ ou un éditeur de code, les mêmes touches annulent plutôt votre saisie.
- Une annulation est enregistrée comme n'importe quelle autre modification. L'annulation porte sur ce que vous avez fait depuis l'ouverture du Constructeur ; l'historique des versions remonte plus loin.

**Historique des versions**, dans la barre d'outils, liste chaque version enregistrée du flux de travail, de la plus récente à la plus ancienne : qui l'a enregistrée, quand, et ce qu'elle a modifié, par exemple `Added "Send Email" (send-email-1)`. Les modifications que vous enregistrez à moins de 10 minutes d'intervalle forment une seule version : une version est donc un morceau de travail plutôt que chaque clic. Les modifications faites via l'API sont aussi des versions, et chaque modification faite par Ask AI est une version à part, qui indique qu'Ask AI l'a faite pour vous. Restaurer la version précédente annule exactement ce qu'a fait Ask AI. Quand la modification d'Ask AI a été faite par-dessus une modification que vous n'aviez pas encore vue, le Builder les affiche comme deux étapes : Annuler reprend la seule modification d'Ask AI, et la modification enregistrée avant elle est l'étape précédente.

Pour revenir à une version antérieure :

:::steps
1. Cliquez sur **Historique des versions** dans la barre d'outils.
2. Cliquez sur **Aperçu** sur la version. L'aperçu liste ce que sa restauration changerait et montre la version sur un canevas à part. Cliquez sur un bloc de ce canevas pour lire ses paramètres.
3. Cliquez sur **Restaurer cette version**. La version revient sur le canevas et est enregistrée aussitôt.
:::

La restauration est une modification comme une autre. Elle est enregistrée comme une nouvelle version qui indique quelle version elle a restaurée : vous pouvez donc l'annuler, ou restaurer la version que vous aviez avant. Toute personne qui peut ouvrir le flux de travail peut voir son historique ; restaurer une version demande l'autorisation de modifier le flux de travail. Les 100 versions les plus récentes de chaque flux de travail sont conservées.

## Étapes suivantes

:::cards
- [Déclencheurs](/docs/workflows/triggers): Les cinq façons dont un flux de travail peut démarrer.
- [Composants](/docs/workflows/components): Tous les blocs que vous pouvez ajouter, avec leurs paramètres et leurs sorties.
- [Variables](/docs/workflows/variables): Faites circuler les données entre les blocs et gardez-en les secrets à l'écart.
- [Exécutions](/docs/workflows/runs-and-logs): Vérifiez ce que chaque exécution a fait, étape par étape.
:::
