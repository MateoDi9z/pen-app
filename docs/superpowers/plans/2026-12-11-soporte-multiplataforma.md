# Plan de implementación: PENAPP multiplataforma

> **Para quienes implementen:** usar `subagent-driven-development`. Los pasos se marcan con `- [ ]`.

**Objetivo:** traer y devolver repos de forma segura desde macOS, Windows y Linux en x86-64 y ARM64, con interfaz, CLI, instaladores y actualizaciones.

**Arquitectura:** mantener un único motor de préstamos, esquema de datos compatible y cola compartida. Adaptar en los límites las operaciones de archivos, IPC, procesos, escritorio y distribución; decidir la compatibilidad según el volumen real.

**Stack:** Rust 2024, Tauri 2, Svelte 5, TypeScript, bun y GitHub Actions.

**Diseño:** [soporte multiplataforma](../specs/2026-12-11-soporte-multiplataforma-design.md).

## Restricciones globales

- Solo el worktree `feat/soporte-multiplataforma`; pruebas con carpetas temporales o discos descartables.
- Conservar el origen hasta verificar destino e identidad del volumen. No seguir enlaces ni uniones en operaciones recursivas.
- Configuración, préstamos en curso y artefacto de actualización de macOS ARM64 compatibles con la versión publicada.
- Eventos de montaje sin polling. Errores, UI y documentación en español. No publicar un release.

## Casos que requieren revisión

| Caso | Resultado exigido | Tarea |
|---|---|---|
| `README` local y `Readme` ya presente en un destino insensible | Conflicto antes de escribir | 1 |
| `.env` privado o ACL explícita sin equivalente | Indicar el archivo y conservar el original, también al archivar | 1 |
| Igual tamaño y fecha redondeada, contenido distinto | Detectar cambio o conflicto, sin liberar el origen | 1 |
| Otro volumen aparece en la misma letra o punto de montaje | No continuar ni limpiar el reemplazo | 1–2 |
| Dos clientes CLI y una GUI abren una misma biblioteca | Un dueño, una cola, ninguna segunda transferencia concurrente | 2 |

## 1. Motor y compatibilidad del volumen — Sol

**Archivos:** `src-tauri/src/engine/{paths,snapshot,walk,copy,fsutil,clean,bring,give_back,migration,vault,git}.rs`. Mantener `kind_of(&Path) -> Result<Kind>` y las firmas públicas de traer/devolver. Si se agregan datos a la foto, los campos serán opcionales para leer las fotos existentes.

- [x] Escribir pruebas de transferencia sobre `tempdir`: una colisión con entrada existente deja ambos contenidos intactos; un enlace no soportado, unión o permiso no reproducible devuelve error con la ruta; comparar bytes distintos aun con igual tamaño/fecha. Repetir la guarda en restauración y archivado.
- [x] Ejecutar los casos nuevos con `cargo test --manifest-path src-tauri/Cargo.toml engine::`; registrar los fallos iniciales. Obtener también el resultado de la suite sin modificar en macOS.
- [x] Separar metadatos, sincronización final, reemplazo, identificación de volumen, espacio libre y creación de enlaces por sistema. Probar las capacidades en el destino antes de aplicar el plan; validar todo el árbol resultante, no solo lo que se escribe. No interpretar `\`, prefijos ni dispositivos Windows como rutas relativas portátiles.
- [x] Conservar contenido verificable al comparar fechas ambiguas con la foto inicial. Para fotos anteriores sin prueba suficiente, tratar la divergencia como conflicto; no elegir automáticamente un origen.
- [x] Ejecutar las pruebas anteriores y la suite de motor. Incluir una ida y vuelta completa con `.env`, archivos ignorados y worktrees. Confirmar que el camino de error no retira el origen ni sigue un enlace externo. Commit firmado del motor y sus pruebas.

## 2. CLI, escritorio y dispositivos — Terra

**Archivos:** `src-tauri/src/{runtime,cli,lib,commands,drive,setup,config,library,worker,migration,vault}.rs`, `src-tauri/examples/medir.rs`, `src-tauri/Cargo.toml`. Conservar los comandos Tauri y `Owner::try_acquire`, `request` y `drive_status`: ni la GUI ni la CLI deben duplicar lógica del motor.

- [x] Agregar pruebas de exclusión entre procesos, `pen` sin GUI y con dueño existente, identificación del volumen reemplazado y cancelación de un paso con hijos. Cargar una configuración de macOS anterior y verificar sus raíces y préstamo.
- [x] Ejecutar esos casos en el sistema que corresponda y registrar qué depende actualmente de APIs Unix o de macOS. Cubrir consultas y errores también en Windows.
- [x] Implementar IPC y lock privados por usuario en Windows; mantener el socket Unix. Sustituir dependencias de `$SHELL`, señales y permisos Unix donde corresponda. Instalar el comando `pen` en cada sistema sin reemplazar un comando ajeno.
- [x] Conectar eventos nativos de montaje, expulsión, papelera, explorador y terminal a los comandos existentes. Antes de actuar, resolver el volumen actual y comprobar que es el esperado. Mantener la preparación y Git con el entorno del usuario.
- [x] Ejecutar tests de integración y `cargo clippy --manifest-path src-tauri/Cargo.toml --all-targets -- -D warnings`. Commit firmado de runtime, adaptaciones por sistema y pruebas.

## 3. Distribución, interfaz y documentación — integración

**Archivos:** `.github/workflows/{ci,release}.yml`, `scripts/install.sh`, `src-tauri/tauri.conf.json`, sección de actualización de `src-tauri/src/commands.rs` (después de la tarea 2), `src/lib/components/`, `README.md`, `CONTRIBUTING.md`, `docs/DESIGN.md`, `AGENTS.md`, `skills/pen/SKILL.md`.

- [x] Definir los seis pares sistema/arquitectura y probar la selección del artefacto: un instalador por par, sin volver a ARM64 como opción por defecto; conservar `PENAPP-aarch64.app.tar.gz`. Rechazar un asset ausente sin tocar la instalación.
- [x] Generar y validar paquetes por target; separar compilación de publicación. El job de publicación depende de los seis artefactos y solo corre por lanzamiento explícito. En CI ejecutar el binario nativo y pruebas en los tres sistemas, distinguiendo build cruzado de ejecución.
- [x] Actualizar instalación, actualización y textos de la interfaz con los nombres de herramientas de cada plataforma. Documentar el segundo equipo (registro local y Vault), APFS/exFAT, permisos, desconexión, recuperación y requisitos exactos de desarrollo.
- [x] Ejecutar `bun install --frozen-lockfile`, `bun run build`, `just test`, `just check` y empaquetado local. Registrar por target pruebas realizadas y pendientes, incluyendo USB físico, sin usar el pendrive del usuario. Verificar el diff completo y firmar el commit de integración.

## Pendiente fuera de macOS

- [ ] Correr `cargo test` y la app en Windows (x64 y ARM64) y Linux (x64 y ARM64): lo hace CI
  (`packages.yml`). Desde macOS solo se verificó `cargo clippy --all-targets -D warnings` para
  `x86_64-pc-windows-msvc` y `aarch64-unknown-linux-gnu`.
- [ ] Probar montaje, expulsión y desconexión a mitad de traslado con un USB físico de pruebas
  en cada sistema.
- [ ] Generar el par de claves del updater (`bun tauri signer generate`), cargar
  `TAURI_SIGNING_PRIVATE_KEY`/`_PASSWORD` como secrets y `TAURI_SIGNING_PUBLIC_KEY` como variable.
