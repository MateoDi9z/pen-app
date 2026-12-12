# Usar PENAPP en distintos equipos

El préstamo pertenece a un equipo. Para cambiar de máquina, **devolvé primero el repo,
esperá la verificación y expulsá el disco**. En la otra máquina configurá sus dos carpetas,
agregá el proyecto con el mismo directorio relativo y seleccioná sus repos. Los nombres,
logos, pasos de preparación y fotos de préstamos no se sincronizan entre equipos. No
copies `state.json` de una máquina a otra.

## Instalación

Elegí el archivo de [Releases](https://github.com/MateoDi9z/pen-app/releases) que coincida
con **el sistema y el procesador**. `x86_64` es Intel/AMD de 64 bits; `aarch64` es ARM64.
En macOS y Linux podés consultar `uname -m`; en Windows, **Configuración → Sistema →
Acerca de → Tipo de sistema**.

| Sistema | Paquete | Cómo abrirlo |
|---|---|---|
| macOS Intel o Apple Silicon | `PENAPP-<arquitectura>.app.tar.gz` | Extraé `PENAPP.app` en `Applications` y abrila desde Finder. |
| Windows 11 ARM64 o Windows x64 | `PENAPP-<arquitectura>-setup.exe` | Ejecutá el instalador NSIS del usuario. Necesita Microsoft Edge WebView2 Runtime. |
| Linux ARM64 o x86-64 | `PENAPP-<arquitectura>.AppImage` | Guardala en una ubicación permanente, dale `chmod +x` y ejecutala en una sesión gráfica. La referencia de build es Ubuntu 24.04; no se garantiza compatibilidad con una glibc anterior. |

macOS y Linux también tienen `install.sh` en el release: `sh install.sh` selecciona
la arquitectura. En macOS usa `/Applications` (o `~/Applications` si hace falta);
en Linux instala `~/.local/bin/PENAPP.AppImage`. En Ubuntu, si la AppImage no puede
montarse, instalá `libfuse2t64`. En Windows no hace falta WSL, Git Bash ni un shell Unix
para **usar** la app.

Abrí PENAPP una vez, elegí una carpeta de trabajo local y una carpeta distinta dentro
del disco. Usá **Ajustes → Instalar comando pen** para la CLI. Si el directorio no figura
en `PATH`, la app muestra cuál agregar. Desde una terminal nueva:

```text
pen --help
pen list
pen status
pen bring <id>
pen return <id>
```

Mantené la app instalada en la misma ubicación. Con la ventana abierta `pen` comparte
la cola; con la ventana cerrada puede ejecutar el préstamo. Instalá Git y las herramientas
de tus proyectos (`bun`, `npm`, `pnpm`, `cargo`, etc.) en el equipo en que vas a trabajar.

## Qué disco usar

| Formato | Uso práctico |
|---|---|
| APFS | Adecuado para Mac. Windows no lo monta de forma nativa; la escritura desde Linux no es un flujo soportado por PENAPP. |
| NTFS | Habitual en Windows. macOS normalmente lo monta de solo lectura: que aparezca en Finder no significa que puedas devolver un repo. |
| ext4 | Habitual en Linux. No está montado de forma nativa por macOS o por Windows de escritorio. |
| exFAT | Los tres pueden leer y escribir. No representa todos los nombres, enlaces, permisos Unix ni ACL de un repo. |

La tabla no garantiza la copia de un repo concreto. Importan el volumen **y cómo está
montado**: `README` y `Readme` pueden ser entradas distintas en Linux y una sola en el
destino; un `.env` con modo `0600` no debe terminar legible para otros usuarios. Ante un
conflicto o metadato no representable, conservá el origen y usá un destino compatible.
PENAPP no reformatea discos ni instala drivers. Un disco APFS existente puede seguir
usándose en macOS sin convertirlo a exFAT.

La carpeta de biblioteca se asocia a la identidad del volumen al guardar los ajustes.
Cuando el sistema no expone un identificador, se usa `.penapp-volume-id` en esa carpeta;
no borres ni copies este marcador a otra biblioteca. Si cambió la letra o el punto de
montaje durante un préstamo, recuperá la ubicación anterior para devolverlo. Si hubo
una desconexión, reconectá el mismo disco, revisá el estado y reintentá; no borres el
staging ni la copia local para forzar el resultado.

Para usar Vault, la biblioteca vive en `penapp/workdir` y sus ZIP en `penapp/vault`.
El segundo equipo necesita conocer los mismos identificadores de proyecto y repo para asociar
los archivos. Si no aparecen, usá el equipo que los registró para restaurarlos; no vacíes
`vault` ni crees un préstamo sobre una restauración interrumpida.

## Compilar y probar

Instalá una versión estable de Rust, bun, Git y just. Además:

- **macOS:** Xcode Command Line Tools (`xcode-select --install`).
- **Windows:** Visual Studio Build Tools con *Desarrollo para el escritorio con C++*,
  Windows SDK, herramientas MSVC de tu arquitectura y WebView2. Los comandos `bun` y
  `cargo` de abajo también funcionan directamente desde PowerShell.
- **Ubuntu 24.04:** `build-essential`, `pkg-config`, `libwebkit2gtk-4.1-dev`,
  `libayatana-appindicator3-dev`, `librsvg2-dev`, `libssl-dev`, `libfuse2t64` y `patchelf`.
  Para las integraciones de escritorio: `findmnt` (util-linux), `xdg-utils`, `lsof`, `eject`
  y un `x-terminal-emulator` instalado.

```sh
bun install --frozen-lockfile
bun run build
bun run check
bun test scripts/paths.test.ts
cargo test --locked --manifest-path src-tauri/Cargo.toml
cargo clippy --locked --manifest-path src-tauri/Cargo.toml --all-targets -- -D warnings
bun tauri dev
```

Para reproducir el empaquetado de un runner, usá `bun tauri build --bundles app` en macOS,
`--bundles nsis` en Windows o `--bundles appimage` en Linux. No hacen falta claves para
compilar y probar localmente.

## Publicación y actualizaciones

La CI define seis trabajos nativos; cada uno comprueba la arquitectura de Rust antes
de ejecutar pruebas. En los PR solo corren checks y tests; el empaquetado se valida en cada
push a `master` y en cada release. El workflow **Release** requiere las seis variantes.
Las reúne, verifica que cada paquete tenga su firma y arma `latest.json` con URL de la
versión exacta. Solo entonces publica el borrador. `PENAPP-aarch64.app.tar.gz` conserva
su nombre para clientes macOS anteriores al port.

Antes del primer release multiplataforma, el mantenedor debe crear el par de claves con
`bun tauri signer generate -w <ruta-privada>` y guardar una copia fuera del repositorio.
En GitHub Actions configurar **variable** `TAURI_SIGNING_PUBLIC_KEY` (contenido de la
clave pública) y **secretos** `TAURI_SIGNING_PRIVATE_KEY` y, si corresponde,
`TAURI_SIGNING_PRIVATE_KEY_PASSWORD`. Se usa la misma identidad en releases sucesivos.
Estas firmas verifican actualizaciones Tauri; no son notarización de Apple ni Authenticode.

La app instalada consulta el manifiesto y verifica la firma de su propio paquete.
La instalación espera que no haya transferencias ni preparación en curso. Una build
local sin clave pública informa que no tiene actualizaciones automáticas.

## Validación manual con datos descartables

1. Usá una biblioteca y una carpeta local **de prueba**. Creá un repo con `.git`, un
   archivo sin commitear, un `.env` ficticio y una carpeta regenerable. Anotá el contenido
   que debe volver; incluí, si corresponde, un worktree dentro del proyecto.
2. Traé desde la UI. Comprobá el archivo ignorado y la preparación. Con la app cerrada,
   consultá `pen status`; volvé a abrirla y comprobá que `pen list` apunta a la misma copia.
3. Modificá un archivo en ambos lados y devolvé: debe mostrar conflicto. Resolvelo y
   compará el contenido del pendrive antes de probar en otro sistema.
4. Repetí el recorrido desconectando **solo el USB de prueba** durante la copia. Comprobá
   que el origen sigue disponible, que otro volumen en la misma letra no lo sustituye y
   que la operación se puede reintentar con el original.
5. Probá exFAT con un repo sencillo y después con dos nombres que colisionen o metadatos
   incompatibles. Para un fallo se verifica que el origen quedó íntegro, no solo que salió
   un mensaje. Probá archivar/restaurar en Vault, abrir la terminal y expulsar el disco.
6. Para probar actualización, instalá un release firmado anterior en un equipo de prueba,
   actualizá al siguiente y comprobá que conserva biblioteca, préstamos y `pen`.

**Evidencia:** la definición de la matriz no equivale a una corrida verde. Consultá los
resultados de Actions para el commit a distribuir. Las pruebas locales con carpetas
temporales no validan expulsión física, drivers, permisos del escritorio ni un intercambio
real entre dos equipos. Las pruebas con USB físico y actualización entre dos releases
firmados quedan pendientes hasta ejecutarlas y registrar sistema, arquitectura y formato.
