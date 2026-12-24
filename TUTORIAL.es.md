[English](TUTORIAL.md) | 🌐 **Español**

# Tutorial de MVT Server

MVT Server no es solo un servidor de vector tiles.

Es una plataforma de código abierto diseñada para publicar mapas vectoriales directamente desde PostGIS. A través de una interfaz de administración web podés publicar capas, organizarlas en catálogos y categorías, gestionar usuarios y permisos, configurar estilos MapLibre, servir leyendas, sprites y glifos, monitorear la plataforma y exponer servicios de vector tiles listos para producción sin depender de archivos de configuración complejos.

## Flujo de Trabajo Típico
![MVT-Server](docs/mvt-server.svg)

> ¿Recién llegás a MVT Server? [docs/concepts.es.md](docs/concepts.es.md) repasa las cinco ideas centrales (Base de datos, Capa, Estilo, Mapa, Cliente) en menos de dos minutos.

## Índice
1. [Requisitos](#requisitos)
2. [Instalación](#instalación)
3. [Configuración](#configuración)
4. [Primer Inicio e Inicio de Sesión](#primer-inicio-e-inicio-de-sesión)
5. [El Panel de Administración](#el-panel-de-administración)
6. [Publicando Tu Primera Capa](#publicando-tu-primera-capa)
7. [Consumiendo Tiles](#consumiendo-tiles)
   - [Fuentes de Tiles](#fuentes-de-tiles)
   - [TileJSON (Descubrimiento de Servicios)](#tilejson-descubrimiento-de-servicios)
   - [QGIS](#qgis)
   - [Tokens de Aplicación](#tokens-de-aplicación)
   - [Clientes Web](#clientes-web)
8. [Metadatos y Descubrimiento (OGC API - Records)](#metadatos-y-descubrimiento-ogc-api---records)
9. [Estilos](#estilos)
   - [Sirviendo Estilos](#sirviendo-estilos)
   - [Sprites](#sprites)
   - [Glifos](#glifos)
   - [Leyendas](#leyendas)
10. [Filtrado Avanzado](#filtrado-avanzado)
11. [Caché](#caché)
    - [Deshabilitar la Caché (Solo para Testing)](#deshabilitar-la-caché-solo-para-testing)
12. [Despliegue en Producción](#despliegue-en-producción)
13. [Monitoreo y Métricas](#monitoreo-y-métricas)
---

## Requisitos

- Un sistema operativo soportado por Rust: Linux, FreeBSD, macOS o Windows.
- Acceso a un servidor PostgreSQL con PostGIS 3.0.0 o superior, local o remoto. Las capas geográficas que publiques se leerán desde aquí.
- Un puerto libre para el servidor (por defecto: `5887`).

## Instalación

**Descargá un binario precompilado** para Linux, macOS, Windows o FreeBSD desde el [último release](https://github.com/mvt-proj/mvt-rs/releases/latest):

```sh
curl -LO https://github.com/mvt-proj/mvt-rs/releases/latest/download/mvt-server-linux-gnu-x86_64.zip
unzip mvt-server-linux-gnu-x86_64.zip
```

Reemplazá el nombre del archivo por `mvt-server-darwin-x86_64.zip`, `mvt-server-windows-x86_64.zip` o `mvt-server-freebsd-x86_64.zip` según tu plataforma.

**O compilalo desde el código fuente**, si preferís hacerlo vos mismo. Asegurate de tener [Rust instalado](https://www.rust-lang.org/tools/install) en tu sistema.

```sh
# Clonar el repositorio
git clone https://github.com/mvt-proj/mvt-rs.git
cd mvt-rs

# Compilar para producción
cargo build --release
```

De cualquiera de las dos formas, terminás con un binario `mvt-server`. Podés moverlo a donde quieras — solo asegurate de que pueda encontrar su archivo de configuración (siguiente sección).

> **¿Preferís contenedores?** El repositorio incluye una configuración completa de Docker (MVT Server + PostGIS + Redis) en [`docker-example/`](docker-example/DOCKER_README.md).

## Configuración

MVT Server lee su configuración desde un único archivo `config.yaml`. Hay una referencia completamente comentada en [`config.example.yaml`](config.example.yaml); copialo a `config/config.yaml` y ajustá los valores.

Una configuración completa se ve así (los ajustes opcionales están comentados):

```yaml
server:
  host: "0.0.0.0"
  port: 5887
  # Public base URL used to build absolute URLs (e.g. in TileJSON responses).
  # Set it when running behind a proxy or load balancer.
  # public_url: "https://tiles.example.com"
  # compression: true   # deshabilitado por defecto: normalmente comprime el proxy inverso

# At least one entry named "default" is required.
postgres_databases:
  pool_min: 5
  pool_max: 20
  max_distinct_values: 100
  tile_timeout_secs: 30
  default: "postgres://user:password@host:5432/database"
  # foo: "postgres://user:password@host:5432/database_foo"

database:
  sqlite_path: "mvtrs.db"
  # redis_url: "redis://localhost:6379"   # omit to use the disk cache

# Both secrets must be at least 32 characters long.
security:
  jwt_secret: "change-me-to-a-random-secret-at-least-32-chars-long"
  session_secret: "change-me-to-another-random-secret-at-least-32-chars"
  session_duration_minutes: 20   # session TTL (default: 20)

paths:
  config: "config"
  cache: "cache"
  assets: "map_assets"
  plugins: "plugins"   # directory scanned for Lua plugin files at startup

# Multi-instance setups only. A single server runs as "standalone" (default);
# the other modes (shared | owner | client) are covered in docs/clustering.md.
cluster:
  mode: "standalone"
  # config_watch_interval_secs: 10
  # cache_invalidation_extra_delay_secs: 5
  # owner_url: "https://owner-host:5887"   # required when mode = client
  # shared_secret: "change-me"             # required when mode = owner or client
```

Algunas notas:

- `postgres_databases` puede contener varias conexiones con nombre; cada capa elige de cuál lee. La entrada `default` es obligatoria.
- `pool_min`/`pool_max` definen el tamaño del pool de conexiones por base de datos. Un tile compuesto o de categoría consulta cada layer subyacente en paralelo, así que `pool_max` necesita margen para varios pans concurrentes, no solo una query a la vez. En modo cluster, cada instancia abre su propio pool — mantené `instancias × pool_max` cómodamente por debajo del `max_connections` de Postgres.
- `max_distinct_values` limita cuántos valores distintos devuelve el endpoint admin "distinct" de una layer, y (a 3x ese valor) la cardinalidad estimada a partir de la cual rechaza un campo por ser demasiado alto en cardinalidad en lugar de ejecutar la query completa.
- `tile_timeout_secs` cancela la query de un tile que tarde más de esa cantidad de segundos (30 por defecto, `0` lo desactiva) y responde 504, así una layer pesada no ocupa todas las conexiones del pool.
- `database.sqlite_path` es el archivo SQLite interno donde MVT Server guarda su propia configuración (usuarios, grupos, catálogo, estilos). La ruta es relativa a `paths.config` y el archivo se crea automáticamente en el primer inicio.
- `database.redis_url` cambia la caché de tiles de disco a Redis — ver [Caché](#caché).
- `paths.plugins` apunta al directorio de plugins Lua — ver [docs/plugins.md](docs/plugins.md).
- `cluster` solo importa cuando corrés varias instancias detrás de un balanceador de carga — ver [docs/clustering.md](docs/clustering.md). Cualquier modo que no sea standalone requiere una caché Redis compartida.
- Cada ajuste también puede definirse como variable de entorno con el prefijo `MVT_` y `__` como separador de subclave, por ejemplo `MVT_SERVER__PORT=5887`.
- Cuando corrás detrás de un proxy o balanceador de carga, configurá `server.public_url` para que las URLs absolutas (por ejemplo, en las respuestas de TileJSON) usen tu dominio público.
- La compresión de respuestas queda a cargo del proxy inverso. Si el servidor está expuesto directamente, configurá `server.compression: true` (variable `MVT_SERVER__COMPRESSION`) para comprimir tiles y JSON con zstd, gzip o brotli.

### Orden de prioridad

El servidor busca su archivo de configuración en este orden (de mayor a menor prioridad):

1. Argumento de línea de comandos: `--config /path/to/config.yaml`
2. Ruta por defecto: `config/config.yaml` (relativa al directorio de trabajo)

Los valores individuales se resuelven así: argumentos CLI > variables de entorno `MVT_*` > archivo YAML > valores por defecto.

> **¿Actualizando desde una versión anterior a la 0.18.0?** El archivo `.env` ya no es compatible. Movés sus valores a `config.yaml` usando la estructura de arriba.

## Primer Inicio e Inicio de Sesión

Iniciá el servidor:

```sh
./target/release/mvt-server --config config/config.yaml
```

En el primer inicio, MVT Server inicializa todo lo que necesita: crea su base de datos SQLite interna y una cuenta de administrador inicial con las siguientes credenciales:

- Email: **admin@example.com**
- Contraseña: **admin**

Abrí `http://localhost:5887` en tu navegador (o el dominio correspondiente si el servidor está alojado remotamente) e iniciá sesión.

![Login](docs/login.png)

> **Importante:** cambiá la contraseña por defecto inmediatamente después de tu primer inicio de sesión. Dejarla como `admin` expone tu servidor y tus datos a accesos no autorizados.

Después de iniciar sesión llegás a la página principal, desde donde se accede al panel de administración:

![Home](docs/home.png)

## El Panel de Administración

El panel de administración es donde se gestiona toda la plataforma. Está organizado en estas secciones principales:

### Grupos (Roles de Usuario)

Los grupos definen roles con distintos niveles de acceso. Creá grupos y asignales permisos para controlar quién puede realizar tareas administrativas, publicar capas o crear estilos. Las capas también pueden restringirse para que solo los miembros de ciertos grupos puedan consumirlas, ya sea desde la interfaz web, con un token o con Basic Auth. Los miembros del grupo "admin" pueden ver todas las capas.

### Usuarios

Creá y gestioná cuentas de usuario, y asigná cada usuario a uno o más grupos. Solo los usuarios que pertenecen al grupo "admin" pueden realizar tareas administrativas como gestionar usuarios, grupos, categorías, el catálogo y los estilos.

### Aplicaciones

Dale a cada programa que lee capas restringidas su propio token, con sus propios grupos y vencimiento: se explica en [Tokens de Aplicación](#tokens-de-aplicación).

### Categorías

Las categorías funcionan como espacios de nombres que organizan capas y estilos de forma lógica. También forman parte de cada URL de tile (`category:layer_name`), y son especialmente útiles cuando se trabaja con una gran cantidad de capas.

### Catálogo (Publicación de Capas)

La sección central del panel: aquí declarás las capas geográficas a publicar como vector tiles — su fuente de datos, campos, rango de zoom, política de caché y permisos de acceso. La siguiente sección lo explica paso a paso.

![Catalog](docs/catalog.png)

Para crear una capa similar a una existente, usá **Clonar** en el menú de su fila: abre el formulario de capa precargado con la misma configuración y un nombre sugerido, y no se guarda nada hasta que lo envíes. Los estilos ofrecen la misma acción.

### Estilos

Definí y gestioná estilos de renderizado siguiendo la [MapLibre Style Specification](https://maplibre.org/maplibre-style-spec/): colores, símbolos, etiquetas, escalas de color. Los estilos publicados pueden ser consumidos por clientes como QGIS y MapLibre — cubierto en [Estilos](#estilos).

### Metadatos

Para cada capa publicada, la sección **Metadatos** (`/admin/metadata`) gestiona un único registro de metadatos inspirado en ISO 19115: idioma, categoría temática, palabras clave, propósito, linaje, escala, resolución espacial, estado, fechas de creación/publicación/revisión, extensión temporal, enlaces a servicios externos (WMS/WFS/WCS/URL genérica), y una lista repetible de contactos responsables (individuo/organización/cargo/email/teléfono/rol).

Una capa debe estar **publicada** antes de poder crear o editar un registro de metadatos para ella. El título, el resumen y el bounding box nunca se ingresan a mano — se derivan automáticamente de la capa misma (alias, descripción, extensión calculada), de modo que nunca se desactualizan respecto del catálogo; lo mismo aplica a la **Proyección**, que es de solo lectura y se deriva del SRID de la capa.

Estos registros son lo que sirve el endpoint de descubrimiento OGC API - Records — ver [Metadatos y Descubrimiento (OGC API - Records)](#metadatos-y-descubrimiento-ogc-api---records).

## Publicando Tu Primera Capa

1. Andá al menú **Catálogo**
2. Hacé clic en **Agregar Capa**
3. Completá el formulario

![Publish Layer](docs/publish_layer.png)

El campo **Name** debe contener una sola palabra, preferentemente en minúsculas. **Alias** acepta una etiqueta más descriptiva.

El formulario lista los esquemas disponibles en la base de datos PostgreSQL. Después de seleccionar un esquema, se muestran sus tablas (capas geográficas); una vez seleccionada una tabla, se muestran sus campos. Se recomienda publicar solo los campos que realmente necesitás.

También es recomendable configurar bien **ZMin** y **ZMax** para mejorar el rendimiento — por ejemplo, no tiene sentido poner ZMin = 0 para una capa de una localidad pequeña. Después de agregar la capa, podés usar la vista de mapa para encontrar los valores de zoom apropiados.

La mayoría de los campos restantes pueden dejarse con sus valores por defecto.

Al configurar la caché, considerá con qué frecuencia cambian los datos de la capa:

- **Cache** se expresa en segundos; cada capa gestiona su propia expiración de forma independiente.
- Para capas que cambian con poca frecuencia, poné **Cache = 0**: los tiles cacheados nunca expiran.
- La caché de una capa puede limpiarse en cualquier momento con el botón correspondiente — más sobre esto en [Caché](#caché).

### Probando la Capa

Usá el botón **Map** para verificar que los parámetros ingresados en el formulario son correctos y que la capa se está sirviendo.

![Testing Layer](docs/testing_layer.png)

### Capas de Etiquetas (Evitando Etiquetas Duplicadas)

Cuando un polígono o línea cruza varios tiles, un estilo de etiqueta simple con `symbol-placement: "point"` repite la etiqueta una vez por cada fragmento del tile. La opción **Label layer** (disponible para geometrías `polygons` y `lines`, no para `points`) evita esto sin necesitar una vista en la base de datos: al activarla, el servidor publica automáticamente una segunda sub-capa MVT llamada `{nombre_de_capa}_labels`, que contiene un punto por feature (`ST_PointOnSurface`) en vez de la geometría completa.

Para usarla:

1. Activá **Label layer** al crear o editar la capa.
2. En tu estilo, agregá una capa `symbol` cuyo `source-layer` sea `{nombre_de_capa}_labels` (por ejemplo, `parcelas_labels`), y configurá `text-field` con el atributo que querés mostrar.
3. Dejá tus capas de estilo `fill`/`line` existentes apuntando al `source-layer` original (`{nombre_de_capa}`) — las dos sub-capas conviven en el mismo tile.

El punto de la etiqueta se calcula una sola vez por feature (no por tile), así que un polígono grande que atraviesa muchos tiles solo tiene etiqueta en el único tile que contiene su punto `ST_PointOnSurface` — no sigue el mapa mientras paneás sobre el feature.

**Label layer** es una alternativa cómoda a crear una vista dedicada en la base de datos con solo la geometría de punto y el/los campo(s) de etiqueta. Una vista hecha a mano generalmente rinde mejor, porque solo lleva lo que la etiqueta necesita (el punto y el campo de etiqueta), mientras que **Label layer** reutiliza la query de la capa base y por lo tanto inyecta todos los campos publicados de la capa base también en la sub-capa `_labels`. Preferí **Label layer** cuando querés una configuración rápida sin tocar la base de datos; preferí una vista cuando la capa base publica muchos campos y querés minimizar el tamaño del tile de etiquetas.

Editar la configuración de una capa (incluido activar/desactivar **Label layer**) invalida automáticamente su caché de tiles del lado del servidor, así que la próxima solicitud regenera los tiles con la nueva sub-capa. Si un cliente (QGIS, un editor de estilos basado en navegador, etc.) sigue sin mostrar las etiquetas después de eso, revisá primero la caché de red propia del cliente — puede estar reutilizando un tile o una respuesta de TileJSON que ya había descargado antes.

### Simplificar geometrías pesadas en zooms bajos

Una capa con geometrías de muchos vértices — límites administrativos, el parcelario catastral completo de una provincia o estado, costas, cualquier cosa disuelta o importada de OpenStreetMap — tiene un costo real en los niveles de zoom alejados: cada vértice se transforma, recorta y codifica en el tile aunque la mayor parte de ese detalle termine colapsando en unos pocos píxeles al renderizarse. Dos campos, disponibles al crear o editar una capa, permiten cambiar ese detalle por tiles más chicos y baratos en zoom bajo:

- **Simplify below zoom** (`zoom_simplify`): el nivel de zoom por debajo del cual el servidor simplifica la geometría antes de armar el tile. `0` (el valor por defecto) deshabilita la simplificación por completo — cualquier capa existente sigue comportándose exactamente igual que antes hasta que la activés.
- **Simplify tolerance (m)** (`simplify_tolerance`): qué tan agresiva es la simplificación, en metros. El servidor reproyecta la geometría a EPSG:3857 antes de simplificar, así que este valor significa lo mismo sin importar el SRID de origen de la capa. El valor por defecto es `10`.

Por ejemplo, una capa que cubre todas las parcelas catastrales de una provincia o estado se puede navegar sin problema entre `z0` y `z9` como vista general densa — a ese zoom nadie está leyendo los límites de una parcela individual, se está mirando la forma del territorio completo. Configurar **Simplify below zoom** en `10` y **Simplify tolerance (m)** en `20` significa: por debajo del zoom 10, colapsar cualquier detalle de geometría más fino que ~20 metros antes de codificar el tile; en zoom 10 en adelante (cuando alguien efectivamente se acerca para inspeccionar una parcela) los tiles se construyen con la geometría completa y sin simplificar, como siempre. Cuanto más pesada y detallada sea la geometría de origen, mayor la ganancia — una capa simple con pocos vértices por feature va a notar poca o ninguna diferencia, así que no hay problema en dejarlo activado con un valor por defecto razonable aunque no estés seguro de necesitarlo.

Internamente el servidor usa `ST_SimplifyPreserveTopology` (no `ST_Simplify` directo), que evita generar polígonos autointersectados o inválidos — importante para capas armadas a partir de uniones disueltas o datos de OSM, que frecuentemente ya tienen pequeños defectos de topología de por sí.

**Por qué EPSG:3857, y por qué no es configurable:** cada tile que el servidor entrega se reproyecta a EPSG:3857 (Web Mercator) antes de codificarse, sin importar el SRID de origen de la capa, y esto no es un ajuste por capa. No es una limitación de PostGIS — `ST_TileEnvelope` puede calcular una grilla de tiles en cualquier proyección si se le pasan límites (`bounds`) personalizados — es que las direcciones `{z}/{x}/{y}` de cada URL que este servidor entrega *son* coordenadas de la grilla estándar de Web Mercator, la misma que MapLibre GL, Mapbox GL JS, Leaflet y las capas XYZ de QGIS asumen sin que nadie les avise. Servir la grilla de tiles de otra proyección bajo esas mismas direcciones `{z}/{x}/{y}` desincronizaría en silencio lo que cada uno de esos clientes calcula por su cuenta al mover el mapa o cambiar de zoom, porque ninguno negocia una grilla alternativa (eso es un concepto de WMTS/OGC API – Tiles, no algo que soporte un source XYZ de tiles vectoriales común). Reproyectar a 3857 además es barato — 4326→3857 es una fórmula cerrada, sin grillas de datum ni iteración, el costo escala linealmente con la cantidad de vértices — así que tampoco hay una razón de performance para evitarlo. Si alguna vez necesitás tiles en otra grilla no-Mercator (por ejemplo, datos cerca de los polos, donde Web Mercator deja de ser usable más allá de aproximadamente ±85° de latitud), eso es otro protocolo (WMTS con un TileMatrixSet personalizado) y otra feature aparte, no un ajuste de esta.

Esto no tiene relación con **Zoom threshold for new Buffer/Extent** (cubierto a continuación): ese ajuste controla la *precisión* (qué tan exacto se dibuja el borde de un feature, por ejemplo para que la herramienta "identificar" no seleccione por error a la parcela vecina al hacer click cerca de un borde), mientras que **Simplify below zoom** controla la *cantidad de vértices* por motivos de costo de renderizado/transferencia en zooms de vista general. Operan sobre rangos de zoom distintos e independientes, y se pueden ajustar juntos sin conflicto.

Como con cualquier otro ajuste de capa, guardar un cambio en cualquiera de estos dos campos invalida automáticamente la caché de tiles de esa capa del lado del servidor.

### Agrupar puntos densos

Una capa de `points` con muchos miles de features se convierte en una mancha ilegible de puntos superpuestos en zoom bajo, y cada uno de esos puntos igual tiene que codificarse en el tile. El **agrupamiento de puntos** (point clustering) hace que el servidor fusione los puntos cercanos en un único punto de grupo, así el tile se mantiene chico y el mapa legible. Solo está disponible para capas de `points` y viene desactivado por defecto. Lo controlan cuatro campos:

- **Cluster points** (`point_clustering`): `yes` o `no` (el valor por defecto). Mientras sea `no`, ninguno de los otros campos tiene efecto.
- **Cluster radius (px)** (`point_cluster_radius`): el tamaño de una celda de agrupamiento en píxeles de pantalla. El valor por defecto es `50`.
- **Minimum points per cluster** (`point_cluster_min_points`): cuántos puntos necesita una celda para convertirse en un grupo. El valor por defecto es `2`; cualquier valor menor que `2` se trata como `2`.
- **Stop clustering at zoom** (`point_cluster_max_zoom`, opcional): desde este nivel de zoom en adelante los puntos nunca se agrupan. Dejalo vacío para agrupar en todos los zooms donde la densidad lo justifique.

![Points Cluster](docs/points_cluster.png)

Cómo funciona: cada tile se divide en una grilla alineada con los bordes del tile, con `round(512 / radio)` celdas por lado (un radio de `50` da una grilla de 10x10). Una celda con al menos **Minimum points per cluster** puntos se reemplaza por un único punto ubicado en el centroide de sus miembros, que lleva un solo atributo, `point_count`. Los puntos en celdas por debajo del mínimo se emiten sin cambios, con todos sus atributos configurados. Tené en cuenta que el nivel de zoom no decide nada por sí solo: lo que decide es la *densidad por celda*. Una zona poco densa sigue mostrando puntos individuales incluso en zoom bajo, y una densa se agrupa hasta llegar a **Stop clustering at zoom**.

Algunos detalles que conviene conocer:

- Los grupos cercanos al borde de un tile se dibujan en ambos tiles vecinos (el buffer del tile lo garantiza), pero sus conteos nunca se parten ni se duplican — el mismo grupo muestra el mismo `point_count` de un lado y del otro.
- `max_records` se ignora mientras el agrupamiento está activo, ya que es el agrupamiento lo que mantiene chico el tile. Los filtros por query string y los filtros de plugins Lua se aplican *antes* de agrupar, de modo que un mapa filtrado agrupa solo los puntos que coinciden.
- Cuando el agrupamiento está habilitado, el TileJSON de la capa lista `point_count` (de tipo Number) entre sus campos.
- Una columna de origen que se llame literalmente `point_count` se descarta de los tiles agrupados, para que no se confunda con el conteo del grupo.
- Un feature MultiPoint cuenta como un único feature (su punto representativo).
- El agrupamiento requiere PostgreSQL 12 o posterior, porque la query agrupada usa CTEs `MATERIALIZED`, así que necesitás esa versión como mínimo.
- Al actualizar una capa mediante la API de administración (`PUT /api/catalog/layer/{id}`), enviá la capa completa: la actualización reemplaza todos los campos, de modo que omitir los campos de agrupamiento lo desactiva y devuelve los otros tres a sus valores por defecto. Así se comportan todos los campos opcionales de la capa, no es algo propio del agrupamiento.

Para darle estilo al resultado, usá tres capas de MapLibre sobre el mismo `source-layer`: una para los círculos de los grupos, una para las etiquetas con el conteo y una para los puntos que no se agruparon. Reemplazá `my-source` y `my_points` por el nombre de tu source y de tu capa:

```json
[
  {
    "id": "points-clusters",
    "type": "circle",
    "source": "my-source",
    "source-layer": "my_points",
    "filter": ["has", "point_count"],
    "paint": {
      "circle-color": "#2a7de1",
      "circle-opacity": 0.8,
      "circle-radius": ["step", ["get", "point_count"], 14, 10, 20, 100, 28]
    }
  },
  {
    "id": "points-cluster-count",
    "type": "symbol",
    "source": "my-source",
    "source-layer": "my_points",
    "filter": ["has", "point_count"],
    "layout": {
      "text-field": ["get", "point_count"],
      "text-size": 12
    },
    "paint": {
      "text-color": "#ffffff"
    }
  },
  {
    "id": "points-single",
    "type": "circle",
    "source": "my-source",
    "source-layer": "my_points",
    "filter": ["!", ["has", "point_count"]],
    "paint": {
      "circle-color": "#e1572a",
      "circle-radius": 5
    }
  }
]
```

Si tu estilo usa `text-field` con una fuente, acordate de configurar los glifos como se describe en la sección [Glifos](#glifos).

Para tablas con millones de puntos, el agrupamiento igual tiene que leer todos los puntos dentro de la extensión del tile, así que ayudá al servidor: configurá un zoom mínimo (`zmin`) en la capa para que nunca se pidan los tiles de vista general más pesados, o publicá una vista (materializada) que ya filtre o reduzca la tabla. Los tiles se cachean como cualquier otro, por lo que el costo se paga una sola vez por tile. Como con cualquier otro ajuste de capa, guardar un cambio en cualquiera de estos campos invalida la caché de tiles de esa capa del lado del servidor.

## Consumiendo Tiles

Tu capa está publicada — ahora vamos a consumirla desde distintos clientes. MVT Server expone *vector tiles* a través de tres tipos de *fuentes*, además de un documento TileJSON por capa para que los clientes se configuren automáticamente.

### Fuentes de Tiles

1. Fuente de una sola capa
2. Fuente multi-capa
3. Fuente basada en categoría

#### 1. Obteniendo Tiles de una Sola Capa

Para obtener *vector tiles* de una sola capa, usá la siguiente ruta:

**Fuente:**
```
http://127.0.0.1:5887/services/tiles/category:layer_name/{z}/{x}/{y}.pbf
```

---

#### 2. Obteniendo Tiles de Múltiples Capas

Para combinar múltiples capas en un solo *tile*, usá esta ruta:

**Fuente:**
```
http://127.0.0.1:5887/services/tiles/multi/category_1:layer_name_1,category_2:layer_name_2/{z}/{x}/{y}.pbf
```

🔹 *Este endpoint devuelve un tile compuesto que contiene las capas `"layer_name_1"` y `"layer_name_2"`.*

**Notas:**
- Se pueden especificar múltiples capas separadas por comas (`,`).
- Útil para mostrar datos combinados en el cliente.

---

#### 3. Obteniendo Tiles por Categoría

Para obtener todas las capas que pertenecen a una categoría específica, usá la siguiente ruta:

**Fuente:**
```
http://127.0.0.1:5887/services/tiles/category/category_1/{z}/{x}/{y}.pbf
```

🔹 *Este endpoint devuelve un tile que contiene todas las capas de la categoría `"category_1"`.*

---

#### Resumen

| Tipo de Fuente | Ruta Base | Ejemplo |
|------------|-----------|---------|
| **Una sola capa** | `/services/tiles/{layer}/{z}/{x}/{y}.pbf` | `/services/tiles/rivers/12/2345/3210.pbf` |
| **Múltiples capas** | `/services/tiles/multi/{layers}/{z}/{x}/{y}.pbf` | `/services/tiles/multi/rivers,roads/12/2345/3210.pbf` |
| **Por categoría** | `/services/tiles/category/{category}/{z}/{x}/{y}.pbf` | `/services/tiles/category/hydrography/12/2345/3210.pbf` |

Notas:

- Cada capa dentro de un tile compuesto sigue sus propias reglas de visibilidad, publicación y caché.
- La composición se realiza a nivel del servidor (aprovechando la caché integrada) en lugar de en la base de datos.

### TileJSON (Descubrimiento de Servicios)

Cada capa publicada también expone un documento [TileJSON 3.0.0](https://github.com/mapbox/tilejson-spec/tree/master/3.0.0), para que los clientes (MapLibre, QGIS, OpenLayers) puedan descubrir la URL de tiles, el rango de zoom, los límites y el esquema de campos sin configuración manual.

**Índice de capas disponibles:**
```
http://127.0.0.1:5887/services/tilejson
```
Devuelve un array JSON con `id`, `name`, `description` y `tilejson_url` para cada capa publicada visible para el usuario que hace la solicitud.

**Documento por capa:**
```
http://127.0.0.1:5887/services/tilejson/category:layer_name.json
```
Devuelve el documento TileJSON de esa capa:

```json
{
  "tilejson": "3.0.0",
  "tiles": ["http://127.0.0.1:5887/services/tiles/category:layer_name/{z}/{x}/{y}.pbf"],
  "vector_layers": [
    {
      "id": "layer_name",
      "minzoom": 0,
      "maxzoom": 22,
      "fields": { "id": "int4", "name": "Column comment or type name" }
    }
  ],
  "name": "Layer alias",
  "scheme": "xyz",
  "minzoom": 0,
  "maxzoom": 22,
  "bounds": [-63.08, -31.44, -63.01, -31.39],
  "center": [-63.05, -31.42, 11.0]
}
```

**Notas:**
- `name` proviene del alias de la capa (o de su nombre si no hay alias); `description` proviene de la descripción de la capa.
- Cada entrada de `fields` se describe con el comentario de la columna en PostgreSQL cuando está definido (`COMMENT ON COLUMN ...`), o con el nombre de su tipo en caso contrario.
- El control de acceso replica el del endpoint de tiles: solo se sirven capas publicadas, y las capas restringidas por grupo requieren un usuario de alguno de sus grupos (404 / 403 en caso contrario).
- Detrás de un proxy o balanceador de carga, configurá `server.public_url` (ver [Configuración](#configuración)) para que las URLs del documento usen tu dominio público.

---

### QGIS

1. En el panel Browser, hacé clic derecho en **Vector Tiles** y elegí **New Generic Connection**
2. Dale un nombre a la conexión
3. **URL**: pegá la URL de tiles de la capa publicada, por ejemplo `http://127.0.0.1:5887/services/tiles/category:layer_name/{z}/{x}/{y}.pbf`
4. Configurá **Min. Zoom Level** y **Max. Zoom Level** según la capa
5. **Style URL** se puede dejar vacío por ahora — los estilos se cubren en [Estilos](#estilos)

> **Nota:** la conexión genérica integrada de QGIS solo acepta la plantilla
> de tiles XYZ (`.../{z}/{x}/{y}.pbf`), no una URL de TileJSON. Aun así, el
> documento TileJSON de la capa (`http://.../services/tilejson/category:layer_name.json`)
> es útil acá: te da la URL exacta de tiles para pegar, además de los valores
> de Min/Max Zoom para el diálogo de conexión y el esquema de campos de la
> capa. Plugins como MapTiler pueden consumir URLs de TileJSON directamente.

![QGis Connetion](docs/qgis_connection.png)

![QGIS Render](docs/qgis_render.png)

### Tokens de Aplicación

Un programa que lee capas restringidas a grupos (un visor web, QGIS, un script) puede usar su propio token en lugar de la contraseña de un usuario. En **Aplicaciones** (`/admin/applications`), creá una entrada por programa: vos elegís el nombre, los grupos cuyas capas puede leer y, si querés, el último día en que funciona (UTC).

El token se muestra **una sola vez**, al crearlo; el servidor solo guarda su hash. Si lo perdés, creá otra aplicación y revocá la anterior. Editar una aplicación nunca cambia su token.

Envialo en la cabecera `Authorization` de los pedidos de tiles, TileJSON y metadatos:

```bash
curl -H "Authorization: Bearer mvt_..." \
  "http://127.0.0.1:5887/services/tiles/category:layer_name/12/1382/2468.pbf" -o tile.pbf
```

En MapLibre GL JS, agregá la cabecera solo a los pedidos a tu propio servidor:

```js
const map = new maplibregl.Map({
  // ...
  transformRequest: (url) =>
    url.startsWith("https://tiles.example.com/services/")
      ? { url, headers: { Authorization: "Bearer mvt_..." } }
      : { url }
});
```

En QGIS, abrí la sección **Autenticación** de la conexión de teselas vectoriales, creá una configuración de tipo **API Header** y agregá una cabecera llamada `Authorization` con el valor `Bearer mvt_...`. Es posible que las versiones más viejas de QGIS no ofrezcan ese tipo.

A tener en cuenta:

- Un token solo lee. Nunca abre el panel de administración ni `/api/admin`, y los grupos `admin` y `admin_metadata` no se pueden elegir.
- Un token desconocido, vencido o revocado cuenta como un pedido anónimo: las capas públicas siguen funcionando y las restringidas responden 403.
- Un token dentro de una página web queda a la vista de quien la abra. Ahí limita lo que se puede leer y te permite cortarlo, pero no es un secreto. Servilo siempre por HTTPS.
- Después de revocar un token, los navegadores conservan los tiles que ya tienen hasta que se cumple el `max_cache_age` de la capa (1 hora por defecto). En un clúster, las demás instancias lo aceptan hasta su próxima sincronización.

Los administradores tienen las mismas operaciones en la API JSON: `GET` y `POST /api/admin/applications`, `PUT` y `DELETE /api/admin/applications/{id}`. El cuerpo lleva `name`, `description`, `groups` (nombres) y `expires_on` (`YYYY-MM-DD`); un `PUT` reemplaza todo, así que omitir `expires_on` quita el vencimiento.

---

### Clientes Web

Esta sección ofrece ejemplos de cómo consumir vector tiles desde **MVT Server** usando distintas bibliotecas de mapas: **MapLibre GL JS**, **OpenLayers** y **Leaflet**.

#### MapLibre GL JS
[Ver Ejemplo](examples/maplibre.html)

Este ejemplo muestra cómo integrar vector tiles en un mapa de **MapLibre GL JS**. El mejor enfoque es usar **estilos MapLibre**, que permiten una mejor gestión de capas y más flexibilidad de estilo. El ejemplo carga tres fuentes separadas para polígonos, líneas y puntos:
- **Polígonos:** `public:polygons_example`
- **Líneas:** `public:lines_example`
- **Puntos:** `public:points_example`

Alternativamente, se puede usar una sola fuente para cargar las tres capas a la vez desde:
```
http://127.0.0.1:5887/services/tiles/category/public/{z}/{x}/{y}.pbf
```

También se puede definir una fuente a partir del documento TileJSON de la capa en lugar de escribir el array `tiles` a mano — MapLibre toma automáticamente la URL de tiles, el rango de zoom y los límites:
```js
map.addSource("polygons", {
  type: "vector",
  url: "http://127.0.0.1:5887/services/tilejson/public:polygons_example.json"
});
```

#### OpenLayers
[Ver Ejemplo](examples/openlayers.html)

Este ejemplo ilustra cómo renderizar vector tiles usando **OpenLayers**. Carga las mismas tres fuentes para polígonos, líneas y puntos, y también soporta la fuente combinada para mayor eficiencia.

#### Leaflet
[Ver Ejemplo](examples/leaflet.html)

Este ejemplo muestra cómo usar **Leaflet** con vector tiles. Dado que Leaflet no soporta vector tiles de forma nativa, utiliza plugins para renderizar correctamente los datos de MVT Server.

Cada ejemplo está configurado para obtener tiles desde:
```
http://127.0.0.1:5887/services/tiles/public:{layer}/{z}/{x}/{y}.pbf
```
donde `{layer}` puede ser:
- `polygons_example`
- `lines_example`
- `points_example`

o usar la fuente combinada:
```
http://127.0.0.1:5887/services/tiles/category/public/{z}/{x}/{y}.pbf
```
para las tres capas.

Estos ejemplos son un punto de partida para integrar vector tiles en tus aplicaciones de mapas web.

## Metadatos y Descubrimiento (OGC API - Records)

Cada capa publicada que tiene un registro de metadatos (ver [Metadatos](#metadatos) en el Panel de Administración) queda expuesta para su descubrimiento a través de [OGC API - Records](https://ogcapi.ogc.org/records/), un estándar basado en JSON para buscar catálogos de recursos geoespaciales. Esto **no** es un servicio ISO 19139 XML ni CSW — el contenido del catálogo está alineado con ISO 19115, pero el formato de intercambio es únicamente JSON.

**Endpoints**, todos montados bajo `/services/records`:

| Endpoint | Descripción |
|----------|-------------|
| `GET /services/records` | Página de aterrizaje, con enlaces a conformance y collections. |
| `GET /services/records/conformance` | Clases de conformidad de OGC API - Records declaradas. |
| `GET /services/records/collections` | Lista de colecciones (una única colección `layers`). |
| `GET /services/records/collections/layers` | Descripción de la colección `layers`. |
| `GET /services/records/collections/layers/items` | Búsqueda de registros — admite `q`, `bbox`, `datetime`, `limit`, `offset`, con enlaces de paginación `self`/`next`/`prev`. |
| `GET /services/records/collections/layers/items/{id}` | Un registro individual, donde `{id}` es `{category}:{layer}`. |

> `/openapi` y `/queryables` no están implementados.

Solo se devuelven las capas publicadas con un registro de metadatos y visibles para el usuario que consulta — se aplican las mismas reglas de visibilidad por grupo que rigen los tiles y el TileJSON.

**Ejemplo — buscando registros:**
```sh
curl "http://127.0.0.1:5887/services/records/collections/layers/items?q=parcels&limit=10"
```

**Ejemplo — un registro individual:**
```sh
curl "http://127.0.0.1:5887/services/records/collections/layers/items/mycategory:mylayer"
```

### Conectando desde QGIS (MetaSearch)

1. Habilitá el plugin **MetaSearch** (Plugins → Administrar e instalar plugins).
2. Abrí **Web → MetaSearch → MetaSearch** y creá una **nueva** conexión.
3. Configurá la URL de conexión con la página de aterrizaje: `http://127.0.0.1:5887/services/records`.
4. Usá **Search** para explorar y filtrar las capas publicadas por palabra clave o bounding box.

> **Nota:** la acción de un clic **Load** de QGIS MetaSearch espera un enlace de servicio WMS/WFS/WMTS en el registro, y MVT Server solo publica un enlace genérico de vector tiles — por lo tanto **Load** no va a funcionar con estos registros. Agregá la capa manualmente en su lugar, como **Vector Tile Layer**, usando la URL de tiles del registro (o la de su documento [TileJSON](#tilejson-descubrimiento-de-servicios)); ver [QGIS](#qgis).

## Estilos

Hasta ahora el mapa muestra geometría cruda. Esta sección cubre todo lo relacionado con su apariencia: estilos, los sprites y glifos que referencian esos estilos, y las leyendas generadas a partir de ellos.

### Sirviendo Estilos

MVT Server sirve estilos que definen cómo se renderizan los vector tiles. Pueden consumirse de dos formas:

1. **En QGIS:** los estilos se aplican a nivel de capa, especificando colores, etiquetas, símbolos y escalas de color.
2. **En MapLibre:** los estilos definen un "proyecto" completo, incluyendo fuentes, capas, metadatos, sprites, glifos, niveles de zoom y centro del mapa. Ver la [MapLibre Style Specification](https://maplibre.org/maplibre-style-spec/).

Los estilos se crean y publican desde la sección **Styles** del panel de administración.

![Styles](docs/styles.png)
![New Layer Style](docs/new_layer_style.png)

### Sprites

Los sprites agrupan los íconos que usa un estilo en una sola imagen más un índice JSON. Tus assets deben organizarse así bajo `paths.assets`:

#### Estructura de Directorios

```
map_assets
├── glyphs
└── sprites
    ├── fa-brand
    │   ├── sprite.json
    │   └── sprite.png
    ├── fa-regular
    │   ├── sprite.json
    │   ├── sprite.png
    │   ├── sprite@2x.json
    │   └── sprite@2x.png
    ├── fa-solid
    │   ├── sprite.json
    │   └── sprite.png
    ├── maplibre
    │   ├── sprite.json
    │   ├── sprite.png
    │   ├── sprite@2x.json
    │   └── sprite@2x.png
    └── maptiler
        ├── sprite.json
        ├── sprite.png
        ├── sprite@2x.json
        └── sprite@2x.png
```

#### Sirviendo Sprites

Los sprites son servidos dinámicamente por MVT Server. Cada conjunto de sprites es accesible mediante una URL como esta:

`http://127.0.0.1:5887/services/map_assets/sprites/{sprite_name}/sprite`

Por ejemplo, para usar el conjunto de sprites maplibre:

`http://127.0.0.1:5887/services/map_assets/sprites/maplibre/sprite`

Para configurar esto en el JSON de tu estilo MapLibre:
```
{
  "version": 8,
  "sprite": "http://127.0.0.1:5887/services/map_assets/sprites/maplibre/sprite",
  "sources": { ... },
  "layers": [ ... ]
}
```

Esto le indica a MapLibre que obtenga el JSON y las imágenes de sprites desde tu MVT Server.

#### Creando Sprites Personalizados con Spreet

Para crear tus propios conjuntos de sprites, podés usar [Spreet](https://github.com/flother/spreet), una herramienta simple para generar hojas de sprites y metadatos a partir de imágenes individuales.

### Glifos

Este tutorial te guía a través del proceso de generación de glifos para **MVT Server** usando **fontnik**. Los glifos permiten que el servidor de mapas renderice correctamente las etiquetas de texto.

#### 1. Preparando el Proyecto

Creá un nuevo directorio de proyecto e instalá `fontnik`:

```sh
$ mkdir glyphs-project
$ cd glyphs-project
$ npm install fontnik
# o usando pnpm
$ pnpm install fontnik
```

#### 2. Descargando una Fuente

Descargá una fuente de tu elección. En este ejemplo usaremos **EmblemaOne** de Google Fonts:

[Google Fonts - Emblema One](https://fonts.google.com/specimen/Emblema+One)

Extraé el archivo ZIP descargado y movés `EmblemaOne-Regular.ttf` al directorio `glyphs-project`.

#### 3. Generando Glifos

Creá un directorio para guardar los glifos:

```sh
$ mkdir -p glyphs/EmblemaOne-Regular
```

Ejecutá los siguientes comandos para generar los archivos de glifos para distintos rangos Unicode:

```sh
$ node -e "require('fontnik').range({font: require('fs').readFileSync('EmblemaOne-Regular.ttf'), start: 0, end: 255}, (err, data) => require('fs').writeFileSync('glyphs/EmblemaOne-Regular/0-255.pbf', data))"

$ node -e "require('fontnik').range({font: require('fs').readFileSync('EmblemaOne-Regular.ttf'), start: 256, end: 511}, (err, data) => require('fs').writeFileSync('glyphs/EmblemaOne-Regular/256-511.pbf', data))"

$ node -e "require('fontnik').range({font: require('fs').readFileSync('EmblemaOne-Regular.ttf'), start: 512, end: 767}, (err, data) => require('fs').writeFileSync('glyphs/EmblemaOne-Regular/512-767.pbf', data))"
```

##### Estructura de Directorios Resultante

Después de ejecutar estos comandos, tu directorio `glyphs` debería tener la siguiente estructura:

```
glyphs/
└── EmblemaOne-Regular/
    ├── 0-255.pbf
    ├── 256-511.pbf
    └── 512-767.pbf
```

#### 4. Desplegando Glifos en MVT Server

Movés o copiá el directorio `EmblemaOne-Regular` al directorio de glifos de tu **MVT Server**:

```sh
$ mv glyphs/EmblemaOne-Regular /path/to/map_assets/glyphs/
```

MVT Server ahora podrá servir los glifos.

#### 5. Configurando MapLibre para Usar los Glifos

En el JSON de tu estilo **MapLibre**, agregá la ruta de glifos en la raíz:

```json
{
  "glyphs": "http://127.0.0.1:5887/services/map_assets/glyphs/{fontstack}/{range}.pbf"
}
```

En la sección **layout**, especificá el nombre de la fuente donde sea necesario:

```json
"text-font": ["EmblemaOne-Regular"]
```

##### Nota Importante
La versión actual de MVT Server soporta solo una fuente en el array. Esto se debe a que el servidor verifica de antemano la existencia de la fuente a través del panel de administración.

Los glifos disponibles en el servidor pueden verse desde el menú Glyphs.

### Leyendas

MVT Server puede servir leyendas generadas a partir de estilos publicados en formato SVG, usando la biblioteca [maplibre-legend](https://github.com/mvt-proj/maplibre-legend).

**Endpoint:**
`GET /services/legends/{category}:{style_name}`

#### Parámetros

| Parámetro | Tipo | Ubicación | Descripción |
|-----------|------|-----------|-------------|
| `category:style_name` | String | Ruta | La categoría y el nombre del estilo (ej: `public:moderno`). |
| `layer_id` | String | Consulta | Filtra por un ID de capa específico dentro del estilo. Si se omite, se renderizan todas las capas. |
| `width` | u32 | Consulta | Ancho por defecto para cada ítem de la leyenda (por defecto: `250`). |
| `height` | u32 | Consulta | Alto por defecto para cada ítem de la leyenda (por defecto: `40`). |
| `has_label` | bool | Consulta | Incluye etiquetas de texto en la leyenda (por defecto: `false`). |
| `include_raster` | bool | Consulta | Incluye capas raster en la leyenda (por defecto: `false`). |
| `reverse` | bool | Consulta | Invierte el orden de las capas (por defecto: `false`). |

#### Ejemplos

**Leyenda completa de un estilo:**
```
http://127.0.0.1:5887/services/legends/public:mi_estilo?has_label=true
```

**Leyenda de una capa individual:**
```
http://127.0.0.1:5887/services/legends/public:mi_estilo?layer_id=caminos&has_label=true
```

<!-- screenshot: legends output, individual and combined -->


## Filtrado Avanzado

Más allá de servir capas completas, MVT Server soporta filtrado directamente desde la URL de origen mediante parámetros de consulta (query parameters). Los filtros se traducen dinámicamente en cláusulas SQL `WHERE`, lo que permite mostrar distintos subconjuntos de datos según la consulta del usuario — sin modificar el backend ni exponer la lógica de la base de datos.

---

### Sintaxis de Filtros

El formato de filtro soporta tres modos lógicos y varios operadores similares a SQL.

#### Operadores

| Sufijo        | Equivalente SQL |
|---------------|----------------|
| `__eq` (por defecto) | `=`          |
| `__ne`         | `<>`           |
| `__gt`         | `>`            |
| `__gte`        | `>=`           |
| `__lt`         | `<`            |
| `__lte`        | `<=`           |
| `__like`       | `LIKE`         |
| `__ilike`       | `ILIKE`         |
| `__in`         | `IN` (valores separados por coma) |

#### Modos Lógicos

| Prefijo        | Lógica |
|---------------|-------|
| *(ninguno)*      | `AND` |
| `or__`        | `OR`  |
| `not__`       | `NOT` |

---

### URLs de Ejemplo

```text
/services/tiles/public:states/{z}/{x}/{y}.pbf?or__name__in='FOO','BAR'&or__id__in=6,9,22,24
/services/tiles/public:vtr2024/{z}/{x}/{y}.pbf?or__vur_foo__gte=9000&or__vur_bar__gte=11160000
```

Estas generan cláusulas WHERE como:

```sql
WHERE (name = ANY(ARRAY['FOO','BAR']) OR id = ANY(ARRAY[6,9,22,24]))
```

y

```sql
WHERE (vur_foo >= $1 OR vur_bar >= $2)
```

---

### `filter` definido por el administrador (filtro estático)

En el panel de configuración de la capa, los administradores pueden definir un **filtro SQL fijo** en el campo `filter`. Este filtro se aplica siempre: los parámetros de consulta dinámicos pueden acotar su resultado, nunca ampliarlo.

Usá **Probar filtro**, debajo del campo, para comprobarlo antes de guardar: muestra el mensaje de error de PostgreSQL o cuántos registros coinciden. Un filtro que PostgreSQL rechaza no se puede guardar, ni desde el formulario ni por la API, que responde `400` con el motivo. Si no se puede acceder a la base de datos, la capa se guarda igual: el panel muestra un aviso y la API agrega el encabezado `X-Filter-Check: skipped`.

Al guardar no se leen los datos, así que un error que dependa de ellos (como `code::int > 5` cuando alguna fila tiene texto) solo aparece con el botón. Los filtros de los plugins Lua no forman parte de la prueba.

Por ejemplo, si el administrador definió:

```sql
status = 'public'
```

y el usuario envía:

```
?or__category__eq='roads'
```

el SQL final será:

```sql
WHERE (("category" = $1)) AND (status = 'public')
```

---

### Libertad en los Parámetros de Consulta

En la versión actual, los usuarios pueden especificar **cualquier campo** en la cadena de consulta. No hay restricción sobre qué columnas se pueden consultar. Esto hace que el sistema sea muy flexible, pero también significa que:

> **Deberías controlar la exposición de datos a nivel de capa**, no mediante filtros.

Podría ser deseable en futuras versiones restringir qué campos están permitidos en los filtros, pero esto no está planeado ni garantizado actualmente.

---

### Resumen

- Combiná filtros estáticos (`filter`) y dinámicos (parámetros de consulta).
- Expresá condiciones lógicas usando el AND por defecto, `or__` y `not__`.
- Vincula de forma segura la entrada del usuario para prevenir inyección SQL (excepto `IN`, que actualmente usa literales en línea).
- Compatible con QGIS, MapLibre y clientes web.

### Filtrado programable (plugins)

Más allá de los parámetros de consulta, MVT Server soporta plugins Lua que pueden inspeccionar cada solicitud de tile (usuario, grupos, zoom, cadena de consulta) e inyectar filtros SQL adicionales — útil para control de acceso y seguridad a nivel de fila. Ver [docs/plugins.md](docs/plugins.md).

## Caché

Generar un tile cuesta una consulta a la base de datos, por lo que MVT Server cachea cada tile que sirve. Hay dos backends disponibles:

- **Caché en disco** (por defecto): los tiles se almacenan en el directorio configurado en `paths.cache`. No requiere servicios adicionales — ideal para una configuración de instancia única.
- **Redis**: se habilita configurando `database.redis_url` en `config.yaml`. Es necesario cuando varias instancias corren detrás de un balanceador de carga, para que todas compartan la misma caché y las invalidaciones lleguen a todos los nodos (ver [Despliegue en Producción](#despliegue-en-producción)).

```yaml
database:
  sqlite_path: "mvtrs.db"
  redis_url: "redis://localhost:6379"   # omit to use the disk cache
```

Cuánto tiempo viven los tiles se decide por capa, con dos campos del formulario de capa:

- **Cache** (en segundos): cuánto tiempo se sirve un tile desde la caché antes de regenerarse. `0` significa que los tiles cacheados nunca expiran — recomendado para capas que cambian poco.
- **Delete cache on start**: limpia la caché de la capa cada vez que el servidor arranca.

Editar una capa invalida automáticamente sus tiles cacheados, y la caché de cada capa también puede limpiarse manualmente desde el Catálogo con su botón de purga.

### Deshabilitar la Caché (Solo para Testing)

El flag de línea de comandos `--no-cache` deshabilita por completo la caché de tiles: cada request regenera el tile desde la base de datos, y no se lee ni se escribe nada en Redis/disco.

```sh
cargo run -- --no-cache
```

Está pensado para desarrollo local y tests donde necesitás observar la generación fresca de tiles en cada request. **Nunca uses `--no-cache` en producción** — convierte cada request de tile en una consulta completa a la base de datos, lo que va a saturarla bajo tráfico real.

## Despliegue en Producción

Para uso en producción, corré MVT Server detrás de un proxy inverso como Nginx: puede terminar TLS y comprimir los tiles antes de que salgan de tu red.

### Proxy inverso Nginx

Configuración de ejemplo (`/etc/nginx/sites-available/application.conf`):

```nginx
server {
    listen 80;
    server_name yourdomain.com;

    # Enable gzip compression for vector tiles and API responses.
    # .pbf tiles compress 60-80% on average, significantly reducing bandwidth.
    gzip on;
    gzip_types application/x-protobuf application/octet-stream application/json;
    gzip_min_length 256;
    gzip_proxied any;
    gzip_vary on;

    # Las métricas de Prometheus no tienen autenticación propia en la app —
    # nunca rutees esta ruta hacia internet. Bloqueala acá y recolectala
    # desde dentro de tu red (Prometheus en el mismo host o en un segmento
    # de red privado, contra la app directamente o mediante un server block
    # de nginx solo interno).
    location /api/monitor/metrics {
        deny all;
        return 403;
    }

    # El panel de monitoreo transmite actualizaciones en vivo mediante
    # Server-Sent Events (SSE). Sin estas directivas, Nginx bufferea la
    # respuesta y los gráficos del panel se congelan o se actualizan en
    # ráfagas en vez de cada 5 segundos.
    location /admin/monitor/ssemetrics {
        proxy_pass http://localhost:5887;
        proxy_http_version 1.1;
        proxy_set_header Connection "";
        proxy_buffering off;
        proxy_cache off;
        chunked_transfer_encoding off;
        proxy_read_timeout 1h;
    }

    location / {
        proxy_pass http://localhost:5887;
        proxy_set_header Host $host;
        proxy_set_header X-Real-IP $remote_addr;
    }
}
```

Recordá configurar `server.public_url` en `config.yaml` para que las URLs absolutas (por ejemplo, en las respuestas de TileJSON) usen tu dominio público.

### Escalando horizontalmente

Para distribuir tráfico entre varias instancias de MVT Server — balanceo de carga, caché Redis compartida, sincronización de configuración entre nodos — ver [docs/clustering.md](docs/clustering.md). Para una configuración en contenedores con PostGIS y Redis incluidos, ver [docker-example/](docker-example/DOCKER_README.md).

## Monitoreo y Métricas

MVT Server incluye un panel de monitoreo integrado con visualización de métricas en tiempo real. El servidor expone tanto un panel web como un endpoint de métricas compatible con Prometheus.

### Accediendo al Panel

Navegá a `/admin/monitor/dashboard` para ver métricas del servidor en tiempo real, incluyendo:

- **Uso de CPU**: porcentaje de utilización de CPU del proceso (soporta jails de FreeBSD mediante fallback a getrusage)
- **Memoria**: uso de memoria residente en GB
- **RPS (Requests Per Second)**: throughput de solicitudes en tiempo real
- **Latencia**: tiempo de la última solicitud y tiempos de respuesta promedio en milisegundos
- **Rendimiento de Caché**: aciertos y fallos de caché por segundo

![Dashboard](docs/dashboard.png)

El panel se actualiza cada 5 segundos mediante Server-Sent Events (SSE) y muestra datos históricos en gráficos interactivos.

### Encontrar las Capas Pesadas

Navegá a `/admin/monitor/layers` (enlazada desde el panel) para ver qué capas son lentas o pesadas, de peor a mejor, según las teselas que realmente se pidieron. Al abrir una capa ves todos sus zooms y qué podés cambiar en su configuración.

- Solo cuentan las teselas generadas desde la base de datos. Las servidas desde la caché no.
- **Típico** es la mediana y **Lentas** es el percentil 95; ambos son aproximados. El tiempo máximo y el peso máximo son exactos.
- Si el mapa se mueve antes de que llegue una tesela, esta cuenta solo si ya llevaba más de 1 segundo, con el tiempo esperado hasta ese momento.
- Los tiempos incluyen la espera por una conexión libre a la base, así que una capa muy pesada puede empeorar los tiempos de las demás.
- Una capa se marca como **Pesada** cuando sus teselas lentas superan 1 segundo, una tesela supera los 500 KB sin comprimir o una tesela alcanzó el límite de tiempo (`postgres_databases.tile_timeout_secs`).
- Los números se guardan en memoria: vuelven a empezar al reiniciar el servidor, o con **Reiniciar**, útil para comparar antes y después de un cambio.

Cada tesela que tarda más de 1 segundo también queda en el log como `Slow tile`, con capa, zoom, coordenadas, tiempo y peso (sin peso si alcanzó el límite de tiempo o el cliente dejó de esperar):

```
WARN mvt_server::services::tiles::builder: Slow tile layer=cadastre_parcels z=8 x=86 y=152 ms=2900 bytes=4800000
```

### Métricas de Prometheus

Todas las métricas están disponibles en formato Prometheus en `/api/monitor/metrics`:

```
mvt_server_process_cpu_percent
mvt_server_process_memory_bytes
mvt_server_requests_total
mvt_server_cache_hits_total
mvt_server_cache_misses_total
mvt_server_last_request_latency_seconds
mvt_server_avg_request_latency_seconds
mvt_server_tile_request_duration_seconds_bucket{layer="...",via="cache|database"}
mvt_server_tile_request_duration_seconds_sum{layer="...",via="cache|database"}
mvt_server_tile_request_duration_seconds_count{layer="...",via="cache|database"}
```

`tile_request_duration_seconds` es un histograma desglosado por capa y por vía (`via="cache"` o `via="database"`), a diferencia del promedio móvil de arriba — usá `histogram_quantile()` en Prometheus/Grafana para obtener percentiles reales (p50/p95/p99) de latencia por capa y ver cuánto tiempo se va en la base de datos versus en caché.

Estas métricas pueden ser recolectadas por Prometheus o cualquier sistema de monitoreo compatible para almacenamiento a largo plazo y alertas.

**Nota de seguridad**: este endpoint no tiene autenticación propia — cualquiera que pueda alcanzarlo puede leer las métricas internas de tu servidor. Nunca expongas `/api/monitor/metrics` en internet; bloqueala en el proxy inverso (ver [Proxy inverso Nginx](#proxy-inverso-nginx)) y recolectala solo desde dentro de tu red.

**Nota**: en entornos restringidos como jails de FreeBSD, las métricas de CPU recurren automáticamente a `getrusage()` cuando `sysinfo` no está disponible.
