# Comprobaciones de actualizaciones y seguridad

Una vez al día, un OneUptime autoalojado pregunta a GitHub si hay una versión más reciente y si algún aviso de seguridad publicado por OneUptime afecta a la versión que ejecutas. Cuando alguno la afecta, se pide a tus administradores maestros que actualicen. Esta página explica qué envía la comprobación, qué ves y cómo desactivarla.

:::cards
- [Qué envía la comprobación](#qué-envía-la-comprobación): Three public questions, and nothing about your installation.
- [Qué ves](#qué-ves): El pie de página, el Admin Dashboard y un correo por aviso.
- [Desactiva la comprobación](#desactiva-la-comprobación): Para una red sin acceso a internet, o para usar un espejo.
:::

## Qué envía la comprobación

El worker envía estas solicitudes a la API de GitHub (`api.github.com`), sin token:

| Petición | Qué pregunta |
| --- | --- |
| `GET /repos/OneUptime/oneuptime/releases/latest` | Cuál es la versión más reciente de OneUptime |
| `GET /repos/OneUptime/oneuptime/releases` | Solo mientras haya una versión más reciente, y una vez por cada última versión: las versiones más recientes que la que ejecutas y los cambios incompatibles que indican las notas de cada una |
| `GET /repos/OneUptime/oneuptime/security-advisories?state=published` | Qué avisos de seguridad ha publicado OneUptime, las versiones a las que afecta cada uno y la versión que lo corrige |

No incluyen nada sobre tu instalación: ni la versión que ejecutas, ni su dirección, ni nada sobre tus usuarios, proyectos o datos de monitorización. GitHub ve la dirección IP pública de tu servidor, como en cualquier petición, y un `User-Agent` que nombra a OneUptime. Si un aviso afecta a tu versión se calcula en tu servidor, y ningún navegador llama a GitHub.

GitHub lista las versiones de la más reciente a la más antigua, 100 por página, y la comprobación lee la lista hasta llegar a la versión que ejecutas, como máximo 1000 versiones. Qué versiones hay entre la tuya y la última, y qué indican sus notas de versión, también se calcula en tu servidor.

En el canal estable, `APP_TAG=stable` con Docker Compose o `updateCheck.channel: stable` con Kubernetes, la comprobación lee cada vez, en su lugar, la lista de versiones para hallar la última: la versión más reciente cuyas notas dicen que es una versión estable. Consulta [Actualización](/docs/installation/upgrading) para los canales.

La comprobación se ejecuta cuando arranca el worker y, después, una vez al día. Vuelve a preguntar a GitHub como mucho cada 12 horas, y como mucho una vez por hora tras una petición fallida.

## Qué ves

Solo se avisa a los administradores maestros. Son quienes pueden actualizar, y decirle a cualquier otra persona que el servidor ejecuta una versión con un problema de seguridad conocido señalaría un servidor sin parchear.

- Una versión más reciente añade **Actualización disponible** al pie de página del Dashboard y del Admin Dashboard. Al hacer clic, se abre la guía de actualización.
  - Cuando las versiones entre la que ejecutas y la más reciente indican cambios incompatibles, la descripción emergente de la píldora dice cuántos, y la etiqueta de edición enumera cada uno, empezando por la versión más reciente, con el título que le dan sus notas de versión. Las versiones menores también traen cambios incompatibles, y cada título dice qué hacer.
  - Estado de OneUptime, en el Admin Dashboard, nombra la versión más reciente y esos cambios incompatibles. Avisa mientras haya alguno, mientras un aviso de seguridad afecte a tu versión, mientras no pueda saber qué hay entre medias, o cuando una versión más reciente lleve más de 30 días publicada. Si no, anota la versión, sin avisar.
  - En el canal estable, la versión más reciente es la versión estable más reciente. La descripción emergente de la píldora dice que la instalación sigue el canal estable, y la etiqueta de edición también lo dice, haya o no una versión más reciente.
- Un aviso de seguridad publicado que afecta a la versión que ejecutas añade ahí, en su lugar, **Actualización de seguridad**, en rojo.
- La primera página del Admin Dashboard muestra entonces cada aviso: su gravedad, las versiones a las que afecta, la versión que lo corrige y un enlace al aviso en GitHub. También indica cuándo leyó la comprobación los avisos por última vez y, si la última comprobación falló, por qué.
- Tus administradores maestros y el Correo de notificación admin (**Ajustes** > **Correos** en el Admin Dashboard) reciben un correo sobre cada aviso que afecta a tu versión, y nunca un segundo.

Todo esto desaparece en cuanto ejecutas una versión a la que no afecta ningún aviso. Para actualizar, consulta [Actualización](/docs/installation/upgrading).

## Desactiva la comprobación

En una red sin acceso a internet, o si tu servidor no debe contactar con GitHub, desactiva la comprobación. Entonces no se muestra nada ni se envía nada por correo.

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
Establécelo en `config.env` y después ejecuta `npm start`.
:::

Para comprobar en su lugar contra un espejo dentro de tu red, apunta la comprobación hacia él. El espejo tiene que responder con los formatos de GitHub.

| Valor de Helm | Ajuste de Docker Compose | Predeterminado |
| --- | --- | --- |
| `updateCheck.url` | `LATEST_RELEASE_CHECK_URL` | `https://api.github.com/repos/OneUptime/oneuptime/releases/latest` |
| `updateCheck.securityAdvisoriesUrl` | `SECURITY_ADVISORIES_CHECK_URL` | `https://api.github.com/repos/OneUptime/oneuptime/security-advisories` |

La comprobación lee la lista de versiones en la dirección de la última versión sin su `/latest`. Un espejo cuya dirección no termina en `/releases/latest` no tiene ninguna lista que leer: entonces nada nombra los cambios incompatibles intermedios, y Estado de OneUptime avisa de cada versión más reciente, ya que no puede saber cuáles son rutinarias.

En el canal estable, la comprobación busca la versión estable más reciente en esa lista: un espejo sin lista no tiene ninguna versión estable que ofrecer, y el Admin Dashboard dice que la respuesta no es la de GitHub.

## Cuando no se puede llegar a GitHub

En una red sin acceso a internet, una petición fallida es lo esperado, no un error. El worker la registra con nivel debug, conserva lo último que leyó y vuelve a intentarlo más tarde. El Admin Dashboard indica cuándo se leyeron los avisos por última vez y por qué falló la última comprobación: el límite de frecuencia de GitHub, ninguna ruta hacia GitHub, un tiempo de espera agotado o una respuesta que no es de GitHub.

## Próximos pasos

:::cards
- [Actualización](/docs/installation/upgrading): Actualiza a una versión más reciente, de una versión principal en una.
- [Arquitectura](/docs/self-hosted/architecture): Cada conexión que establece un OneUptime autoalojado.
- [Detrás de una VPN o un cortafuegos](/docs/self-hosted/behind-a-firewall): Qué llega a tu servidor desde fuera.
:::
