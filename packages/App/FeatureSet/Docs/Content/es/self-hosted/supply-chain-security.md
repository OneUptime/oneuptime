# Seguridad de la cadena de suministro

Comprueba lo que instalas antes de que se ejecute: cada versión de OneUptime firma sus imágenes y su chart de Helm, y publica lo que contiene cada imagen y las vulnerabilidades conocidas en ella. Compruébalos en una máquina que llegue a internet, antes de que nada pase a una red aislada.

:::cards
- [Firmas de las imágenes](#verificar-la-firma-de-una-imagen): cosign de Sigstore, vinculado al workflow de publicación de OneUptime.
- [Firma del chart](#verificar-la-firma-del-chart): La clave de OneUptime, comprobada con `helm verify`.
- [SBOM y procedencia](#leer-el-sbom-y-la-procedencia-de-una-imagen): Lo que contiene cada imagen, y cómo se compiló.
- [Informes de vulnerabilidades](#informes-de-vulnerabilidades): Lo que se conocía de cada imagen el día en que se publicó.
:::

## Lo que publica cada versión

| Qué | Dónde | Cómo comprobarlo |
| --- | --- | --- |
| Una firma para cada imagen, de la edición Community y de la Edición Enterprise, en Docker Hub y en el GitHub Container Registry | Junto a cada imagen en el registro | `cosign verify` |
| El chart de Helm, firmado con la clave de OneUptime | El repositorio de charts, con su archivo `.prov` | `helm verify` |
| Un SBOM SPDX y una atestación de procedencia SLSA en cada imagen | Dentro del manifiesto de cada imagen en el registro | `docker buildx imagetools inspect` |
| Un SBOM CycloneDX para cada imagen y arquitectura | La versión en [GitHub](https://github.com/OneUptime/oneuptime/releases) | Léelo, o cárgalo en una herramienta como Dependency-Track |
| Un informe de vulnerabilidades de Grype para cada uno de esos SBOM, y un resumen por gravedad | La versión en GitHub | Léelo |

## Verificar la firma de una imagen

Cada imagen se firma con [cosign](https://docs.sigstore.dev/cosign/system_config/installation/), sin clave: el certificado de firma nombra el workflow de publicación de OneUptime, que GitHub avala, y la firma queda anotada en el registro público de transparencia de Sigstore. No hay ninguna clave que descargar.

```bash
cosign verify docker.io/oneuptime/app:14.0.102 \
  --certificate-identity https://github.com/OneUptime/oneuptime/.github/workflows/release.yml@refs/heads/release \
  --certificate-oidc-issuer https://token.actions.githubusercontent.com
```

Imprime la firma verificada y termina con `0`; cualquier otra imagen, o una que se cambió después de firmarse, falla. El mismo comando comprueba `ghcr.io/oneuptime/app`, las etiquetas `enterprise-14.0.102` de la Edición Enterprise y cualquier otra imagen. La imagen de cada plataforma está firmada, además del índice multiplataforma, así que una imagen guardada para una sola plataforma, como las guarda `air-gap.sh save`, también se verifica por su digest.

## Verificar la firma del chart

Cada versión firma el chart con la clave de OneUptime, cuya huella es `83F2 C1DD F58A 0524 64C4 A172 9D87 E494 AC01 6697`.

:::steps
### Importar la clave

```bash
curl -fsSL https://keybase.io/oneuptime/pgp_keys.asc | gpg --import
gpg --export > oneuptime-keyring.gpg
```

Comprueba que `gpg --list-keys` muestra la huella de arriba.

### Verificar el chart

`air-gap.sh save` guarda el chart y su archivo `.prov` uno junto al otro en la carpeta `chart` del paquete:

```bash
helm verify oneuptime-14.0.102.tgz --keyring oneuptime-keyring.gpg
```

Imprime la clave de firma y el hash del chart, y falla si el chart se cambió.
:::

## Leer el SBOM y la procedencia de una imagen

Cada imagen lleva un SBOM SPDX y una atestación de procedencia SLSA, escritos cuando se compiló:

```bash
docker buildx imagetools inspect docker.io/oneuptime/app:14.0.102 --format '{{ json .SBOM }}'
docker buildx imagetools inspect docker.io/oneuptime/app:14.0.102 --format '{{ json .Provenance }}'
```

Cada versión en GitHub también adjunta un SBOM CycloneDX para cada imagen y arquitectura, con un nombre como `app-14.0.102-linux-amd64.cdx.json`, para que puedas leer lo que contiene una imagen sin llegar a un registro.

## Informes de vulnerabilidades

Cada versión en GitHub adjunta un informe de Grype para cada SBOM CycloneDX, con un nombre como `app-14.0.102-linux-amd64.grype.json`, y `vulnerability-summary.md`, que cuenta los hallazgos de cada imagen por gravedad. Muestran lo que se conocía el día en que se publicó la versión. Para ver lo que se conoce hoy, vuelve a analizar el mismo SBOM con tu propio escáner, por ejemplo:

```bash
grype sbom:app-14.0.102-linux-amd64.cdx.json
```

Las correcciones de seguridad llegan en versiones nuevas. OneUptime publica sus avisos en [GitHub](https://github.com/OneUptime/oneuptime/security/advisories), y la [comprobación de actualizaciones](/docs/self-hosted/update-checks) avisa a tus administradores maestros cuando alguno afecta a la versión que ejecutas.

Un análisis de la imagen `oneuptime/browser-runner` también puede mostrar vulnerabilidades que corrige un Firefox o un Chromium más nuevo. Los [monitores sintéticos](/docs/monitor/synthetic-monitor) se ejecutan en estos navegadores, que vienen con Playwright: OneUptime solo puede incluir uno más nuevo cuando Playwright lo tiene, a menudo semanas después de que Mozilla o Google publiquen el suyo, y entonces lo hace en su siguiente versión. Los navegadores solo abren lo que visitan tus propios monitores sintéticos. En Kubernetes, una sonda sin monitores sintéticos puede prescindir de la imagen: pon `probes.<name>.browserRunner.enabled` en `false` en tus valores de Helm.

## Comprobar un paquete tras pasarlo a la red aislada

`air-gap.sh push` comprueba cada archivo de un paquete con su `SHA256SUMS` antes de subir nada, así que detecta un archivo que cambió por el camino. Para comprobarlo a mano:

```bash
cd oneuptime-air-gap-14.0.102 && sha256sum --check SHA256SUMS
```

## Próximos pasos

:::cards
- [Instalación aislada (air-gapped)](/docs/installation/air-gapped): Lleva una versión a una red sin internet.
- [Guía de bastionado](/docs/self-hosted/hardening): Bastiona la instalación para una red regulada.
- [Correspondencia con NIST SP 800-53](/docs/self-hosted/nist-800-53): Lo que cubre OneUptime, y lo que sigue siendo tuyo.
:::
