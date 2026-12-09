# Vérifications de mise à jour et de sécurité

Une fois par jour, un OneUptime auto-hébergé demande à GitHub si une version plus récente est sortie, et si un avis de sécurité publié par OneUptime concerne la version que vous exécutez. Lorsqu'un avis la concerne, vos administrateurs principaux sont invités à mettre à niveau. Cette page indique ce qu'envoie la vérification, ce que vous voyez et comment la désactiver.

:::cards
- [Ce qu'envoie la vérification](#ce-quenvoie-la-vérification): Three public questions, and nothing about your installation.
- [Ce que vous voyez](#ce-que-vous-voyez): Le pied de page, l'Admin Dashboard et un e-mail par avis.
- [Désactiver la vérification](#désactiver-la-vérification): Pour un réseau sans accès à Internet, ou pour utiliser un miroir.
:::

## Ce qu'envoie la vérification

Le worker envoie ces requêtes à l'API de GitHub (`api.github.com`), sans jeton :

| Requête | Ce qu'elle demande |
| --- | --- |
| `GET /repos/OneUptime/oneuptime/releases/latest` | Quelle est la dernière version de OneUptime |
| `GET /repos/OneUptime/oneuptime/releases` | Seulement tant qu'une version plus récente est sortie, et une fois pour chaque dernière version : les versions plus récentes que celle que vous exécutez, et les changements incompatibles que liste la note de version de chacune |
| `GET /repos/OneUptime/oneuptime/security-advisories?state=published` | Quels avis de sécurité OneUptime a publiés, les versions concernées par chacun et la version qui le corrige |

Rien sur votre installation n'y figure : ni la version que vous exécutez, ni son adresse, ni quoi que ce soit sur vos utilisateurs, vos projets ou vos données de supervision. GitHub voit l'adresse IP publique de votre serveur, comme pour toute requête, et un `User-Agent` qui nomme OneUptime. C'est votre serveur qui détermine si un avis concerne votre version, et aucun navigateur n'appelle GitHub.

GitHub liste les versions de la plus récente à la plus ancienne, 100 par page, et la vérification lit la liste jusqu'à atteindre la version que vous exécutez, au plus 1 000 versions. Quelles versions se trouvent entre la vôtre et la dernière, et ce que listent leurs notes de version, est aussi déterminé sur votre serveur.

Sur le canal stable, `APP_TAG=stable` avec Docker Compose ou `updateCheck.channel: stable` avec Kubernetes, la vérification lit plutôt la liste des versions pour trouver la dernière version, à chaque fois : la version la plus récente dont les notes disent qu'elle est stable. Voir [Mise à niveau](/docs/installation/upgrading) pour les canaux.

La vérification s'exécute au démarrage du worker, puis une fois par jour. Elle interroge de nouveau GitHub au plus toutes les 12 heures, et au plus une fois par heure après une requête qui a échoué.

## Ce que vous voyez

Seuls les administrateurs principaux sont prévenus. Ce sont eux qui peuvent mettre à niveau, et signaler à toute autre personne que le serveur exécute une version présentant une faille de sécurité connue reviendrait à désigner un serveur non corrigé.

- Une version plus récente ajoute **Mise à jour disponible** au pied de page du Dashboard et de l'Admin Dashboard. Un clic dessus ouvre le guide de mise à niveau.
  - Quand les versions entre celle que vous exécutez et la plus récente listent des changements incompatibles, l'infobulle de la pastille indique combien, et l'étiquette d'édition liste chacun d'eux, de la version la plus récente à la plus ancienne, tels que leurs notes de version les intitulent. Les versions mineures apportent aussi des changements incompatibles, et chaque intitulé dit quoi faire.
  - Santé OneUptime, dans l'Admin Dashboard, nomme la version plus récente et ces changements incompatibles. Elle avertit tant qu'il y en a, tant qu'un avis concerne votre version, tant qu'elle ne peut pas savoir ce qui se trouve entre les deux, ou dès qu'une version plus récente est sortie depuis plus de 30 jours. Sinon, elle signale la version, sans avertissement.
  - Sur le canal stable, la version plus récente est la version stable la plus récente. L'infobulle de la pastille indique que l'installation suit le canal stable, et l'étiquette d'édition le dit aussi, qu'il y ait une version plus récente ou non.
- Un avis de sécurité publié qui concerne la version que vous exécutez y ajoute à la place **Mise à jour de sécurité**, en rouge.
- La première page de l'Admin Dashboard liste alors chaque avis : sa gravité, les versions qu'il concerne, la version qui le corrige et un lien vers l'avis sur GitHub. Elle indique aussi quand la vérification a lu les avis pour la dernière fois et, si la dernière vérification a échoué, pourquoi.
- Vos administrateurs principaux et l'E-mail de notification admin (**Paramètres** > **E-mails** dans l'Admin Dashboard) reçoivent un e-mail pour chaque avis qui concerne votre version, et jamais un second.

Tout cela disparaît dès que vous exécutez une version qu'aucun avis ne concerne. Pour mettre à niveau, voir [Mise à niveau](/docs/installation/upgrading).

## Désactiver la vérification

Sur un réseau sans accès à Internet, ou si votre serveur ne doit pas contacter GitHub, désactivez la vérification. Plus rien n'est alors affiché ni envoyé par e-mail.

:::tabs
@tab Kubernetes
```yaml
updateCheck:
  disabled: true
```
@tab Docker Compose
```bash
DISABLE_UPDATE_CHECK=true
```
Définissez cette valeur dans `config.env`, puis exécutez `npm start`.
:::

Pour vérifier plutôt auprès d'un miroir à l'intérieur de votre réseau, faites pointer la vérification vers lui. Le miroir doit répondre dans les formats de GitHub.

| Valeur Helm | Paramètre Docker Compose | Par défaut |
| --- | --- | --- |
| `updateCheck.url` | `LATEST_RELEASE_CHECK_URL` | `https://api.github.com/repos/OneUptime/oneuptime/releases/latest` |
| `updateCheck.securityAdvisoriesUrl` | `SECURITY_ADVISORIES_CHECK_URL` | `https://api.github.com/repos/OneUptime/oneuptime/security-advisories` |

La vérification lit la liste des versions à l'adresse de la dernière version sans son `/latest`. Un miroir dont l'adresse ne se termine pas par `/releases/latest` n'a aucune liste à lire : rien ne nomme alors les changements incompatibles entre les deux, et Santé OneUptime avertit de chaque version plus récente, faute de pouvoir dire lesquelles sont de routine.

Sur le canal stable, la vérification trouve la version stable la plus récente dans cette liste : un miroir sans liste n'a aucune version stable à proposer, et l'Admin Dashboard indique que la réponse ne vient pas de GitHub.

## Quand GitHub est injoignable

Sur un réseau sans accès à Internet, l'échec d'une requête est attendu et ne constitue pas une erreur. Le worker le journalise au niveau debug, conserve ce qu'il a lu en dernier et réessaie plus tard. L'Admin Dashboard indique quand les avis ont été lus pour la dernière fois, et pourquoi la dernière vérification a échoué : la limite de débit de GitHub, aucune route vers GitHub, un délai d'attente dépassé ou une réponse qui ne vient pas de GitHub.

## Étapes suivantes

:::cards
- [Mise à niveau](/docs/installation/upgrading): Passer à une version plus récente, une version majeure à la fois.
- [Architecture](/docs/self-hosted/architecture): Chaque connexion qu'établit un OneUptime auto-hébergé.
- [Derrière un VPN ou un pare-feu](/docs/self-hosted/behind-a-firewall): Ce qui atteint votre serveur depuis l'extérieur.
:::
