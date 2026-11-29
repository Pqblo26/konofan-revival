#!/usr/bin/env python3
"""Añade al catálogo de recursos del cliente los banners de los paneles que no lo tienen.

Cinco misiones de panel (20021, 21021, 21041, 21051, 21071) no tienen su banner en ningún
catálogo del juego (ni global 3.8.7-4.11.6 ni JP 5.9.0): se quitaron al acabar sus eventos. El
cliente pinta un cuadro rosa si no encuentra `panel_mission_small_banner_<id>`.

Este script crea un bundle de Unity por imagen, copiando el del panel 21031 (Unity 2021.3,
Texture2D + Sprite) y cambiando la imagen y los nombres, y escribe un catálogo de Addressables
nuevo con esas claves añadidas. El fondo (`panel_bg_<id>`), que tampoco existe, se apunta al del
panel 21031. No toca la copia de recursos: todo va a `<recursos>/propios/bundles/...`, que el
servidor de estáticos sirve antes que `<recursos>/bundles/` (así un rsync del espejo no lo pisa).

Imágenes (no van en git, son arte del juego): en la carpeta de --imagenes, `<id>.png` sirve para
el banner pequeño y el grande; `<id>_small.png` y `<id>_large.png`, si están, mandan. Se recortan
al centro y se escalan al tamaño del banner original (pequeño 824x124).

Uso (en WSL, con el servidor parado o no: solo escribe ficheros nuevos):
  (Ubuntu 24.04 no deja pip --user fuera de un venv)
  sudo apt install python3-venv && python3 -m venv ~/.venvs/konofan
  ~/.venvs/konofan/bin/pip install UnityPy==1.25.4 Pillow
  ~/.venvs/konofan/bin/python scripts/konofan/paneles-propios.py --recursos /srv/konofd --imagenes ~/paneles-propios
Después, reiniciar el servidor no hace falta: el cliente ve el catálogo nuevo al entrar (cambia
el .hash). Para deshacerlo: borrar <recursos>/propios/bundles.
"""
import argparse
import base64
import hashlib
import json
import os
import random
import struct
import sys
from pathlib import Path

PANELES = [20021, 21021, 21041, 21051, 21071]
PLANTILLA = 21031
# Fondos que no existen -> fondo existente (back_image de master/mission_panel_group.json)
FONDOS = {f"panel_bg_{i}": f"panel_bg_{PLANTILLA}" for i in (21021, 21041, 21051, 21071)}
TIPOS = {"small": "panel_mission_small_banner_{}", "large": "panel_mission_large_banner_{}"}


# --- Catálogo de Addressables (ContentCatalogData en JSON, con los datos binarios en base64) ---

def leer_objeto(datos, pos):
  tipo = datos[pos]
  pos += 1
  if tipo == 0:  # cadena ASCII
    n = struct.unpack_from("<i", datos, pos)[0]
    return datos[pos + 4:pos + 4 + n].decode("ascii")
  if tipo == 1:  # cadena UTF-16
    n = struct.unpack_from("<i", datos, pos)[0]
    return datos[pos + 4:pos + 4 + n].decode("utf-16le")
  if tipo == 4:
    return struct.unpack_from("<i", datos, pos)[0]
  return None


def clave_ascii(texto):
  b = texto.encode("ascii")
  return bytes([0]) + struct.pack("<i", len(b)) + b


class Catalogo:
  def __init__(self, ruta):
    self.json = json.loads(Path(ruta).read_text(encoding="utf-8"))
    c = self.json
    self.claves = bytearray(base64.b64decode(c["m_KeyDataString"]))
    cubos = base64.b64decode(c["m_BucketDataString"])
    entradas = base64.b64decode(c["m_EntryDataString"])
    self.extra = bytearray(base64.b64decode(c["m_ExtraDataString"]))
    self.cubos = []  # (offset de la clave, [entradas])
    pos = 4
    for _ in range(struct.unpack_from("<i", cubos, 0)[0]):
      offset, n = struct.unpack_from("<ii", cubos, pos)
      pos += 8
      self.cubos.append((offset, list(struct.unpack_from(f"<{n}i", cubos, pos))))
      pos += 4 * n
    n = struct.unpack_from("<i", entradas, 0)[0]
    self.entradas = [list(struct.unpack_from("<7i", entradas, 4 + 28 * i)) for i in range(n)]
    self.indice = {}
    for i, (offset, _) in enumerate(self.cubos):
      clave = leer_objeto(self.claves, offset)
      if isinstance(clave, str):
        self.indice[clave] = i
    self.dep_hashes = {e[3] for e in self.entradas}

  def entradas_de(self, clave):
    return [self.entradas[e] for e in self.cubos[self.indice[clave]][1]]

  def opciones_bundle(self, entrada_bundle):
    """JSON de AssetBundleRequestOptions de una entrada de bundle y los bytes que lo preceden."""
    pos = entrada_bundle[4]
    assert self.extra[pos] == 7, "extra de bundle inesperado"
    p = pos + 1
    p += 1 + self.extra[p]  # ensamblado
    p += 1 + self.extra[p]  # clase
    n = struct.unpack_from("<i", self.extra, p)[0]
    cabecera = bytes(self.extra[pos:p])
    return cabecera, json.loads(self.extra[p + 4:p + 4 + n].decode("utf-16le"))

  def nueva_clave(self, texto, entradas):
    assert texto not in self.indice, texto
    offset = len(self.claves)
    self.claves += clave_ascii(texto)
    self.cubos.append((offset, entradas))
    self.indice[texto] = len(self.cubos) - 1
    return len(self.cubos) - 1

  def nuevo_id(self, texto):
    self.json["m_InternalIds"].append(texto)
    return len(self.json["m_InternalIds"]) - 1

  def nuevo_dep_hash(self):
    while True:
      h = random.randint(-2**31, 2**31 - 1)
      if h not in self.dep_hashes and h not in (0, -1):
        self.dep_hashes.add(h)
        return h

  def alias(self, clave, destino):
    """Clave nueva que apunta a las mismas entradas que otra."""
    self.nueva_clave(clave, list(self.cubos[self.indice[destino]][1]))

  def anadir_bundle(self, plantilla_clave, nombre_bundle, nombre_interno, tamano, rutas_assets, claves_assets):
    """Añade un bundle nuevo (copiando la forma de las entradas de la plantilla) y sus assets.

    nombre_bundle: m_Hash y nombre del fichero; nombre_interno: m_BundleName (el nombre del
    AssetBundle dentro del fichero, sin «.bundle»), igual que en los bundles del juego."""
    plantilla_assets = self.entradas_de(plantilla_clave)
    plantilla_bundle = self.entradas[self.cubos[plantilla_assets[0][2]][1][0]]
    cabecera, opciones = self.opciones_bundle(plantilla_bundle)
    opciones.update({
      "m_Hash": nombre_bundle,
      "m_Crc": 0,  # sin comprobación de CRC
      "m_BundleName": nombre_interno,
      "m_BundleSize": tamano,
      "m_UseCrcForCachedBundles": False,
    })
    texto = json.dumps(opciones, separators=(",", ":")).encode("utf-16le")
    extra_pos = len(self.extra)
    self.extra += cabecera + struct.pack("<i", len(texto)) + texto

    id_bundle = self.json["m_InternalIds"][plantilla_bundle[0]].rsplit("/", 1)[0] + f"/{nombre_bundle}.bundle"
    i_bundle = len(self.entradas)
    clave_bundle = self.nueva_clave(f"{nombre_bundle}.bundle", [i_bundle])
    self.entradas.append([self.nuevo_id(id_bundle), plantilla_bundle[1], -1, 0, extra_pos, clave_bundle,
                          plantilla_bundle[6]])
    dep_hash = self.nuevo_dep_hash()
    for ruta, clave in zip(rutas_assets, claves_assets):
      i_ruta = self.nuevo_id(ruta)
      primeras = len(self.entradas)
      n = len(plantilla_assets)
      i_clave = self.nueva_clave(clave, list(range(primeras, primeras + n)))
      for p in plantilla_assets:  # una por tipo (Texture2D y Sprite)
        self.entradas.append([i_ruta, p[1], clave_bundle, dep_hash, -1, i_clave, p[6]])

  def guardar(self, ruta):
    c = self.json
    cubos = bytearray(struct.pack("<i", len(self.cubos)))
    for offset, entradas in self.cubos:
      cubos += struct.pack("<ii", offset, len(entradas)) + struct.pack(f"<{len(entradas)}i", *entradas)
    entradas = bytearray(struct.pack("<i", len(self.entradas)))
    for e in self.entradas:
      entradas += struct.pack("<7i", *e)
    struct.pack_into("<i", self.claves, 0, len(self.cubos))
    c["m_KeyDataString"] = base64.b64encode(bytes(self.claves)).decode()
    c["m_BucketDataString"] = base64.b64encode(bytes(cubos)).decode()
    c["m_EntryDataString"] = base64.b64encode(bytes(entradas)).decode()
    c["m_ExtraDataString"] = base64.b64encode(bytes(self.extra)).decode()
    datos = json.dumps(c, separators=(",", ":"), ensure_ascii=False).encode("utf-8")
    Path(ruta).write_bytes(datos)
    Path(ruta).with_suffix(".hash").write_text(hashlib.md5(datos).hexdigest())


# --- Bundles ---

def ajustar(imagen, ancho, alto):
  """Recorta al centro a la proporción del banner y escala."""
  from PIL import Image
  imagen = imagen.convert("RGBA")
  proporcion = ancho / alto
  if imagen.width / imagen.height > proporcion:
    nuevo = round(imagen.height * proporcion)
    x = (imagen.width - nuevo) // 2
    imagen = imagen.crop((x, 0, x + nuevo, imagen.height))
  else:
    nuevo = round(imagen.width / proporcion)
    y = (imagen.height - nuevo) // 2
    imagen = imagen.crop((0, y, imagen.width, y + nuevo))
  return imagen.resize((ancho, alto), Image.Resampling.LANCZOS)


def nombre_interno(clave):
  """m_BundleName del bundle propio de una clave (32 hex, como los del juego)."""
  return hashlib.md5(f"propio-{clave}".encode()).hexdigest()


def crear_bundle(plantilla, nombre_viejo, nombre_nuevo, imagen):
  """Copia del bundle de plantilla con otra imagen y los nombres cambiados."""
  import UnityPy
  from UnityPy.enums import TextureFormat
  env = UnityPy.load(str(plantilla))
  bundle = env.file
  cab_nuevo = "CAB-" + hashlib.md5(f"propio-cab-{nombre_nuevo}".encode()).hexdigest()
  for obj in env.objects:
    tipo = obj.type.name
    datos = obj.read()
    if tipo == "Texture2D":
      datos.m_Name = nombre_nuevo
      datos.set_image(ajustar(imagen, datos.m_Width, datos.m_Height), target_format=TextureFormat.RGBA32)
      datos.save()
    elif tipo == "Sprite":
      datos.m_Name = nombre_nuevo
      datos.save()
    elif tipo == "AssetBundle":
      # En los bundles del juego se llama como su m_BundleName del catálogo + «.bundle»
      datos.m_Name = f"{nombre_interno(nombre_nuevo)}.bundle"
      if getattr(datos, "m_AssetBundleName", None):
        datos.m_AssetBundleName = datos.m_Name
      datos.m_Container = [(ruta.replace(nombre_viejo, nombre_nuevo), info) for ruta, info in datos.m_Container]
      datos.save()
  # Nombre interno (CAB-...) distinto del original: Unity no carga dos bundles con el mismo.
  archivos = {}
  for nombre, f in bundle.files.items():
    if nombre.endswith(".resS"):
      continue  # la imagen va ahora dentro del propio fichero
    nuevo = cab_nuevo + nombre[len(nombre.split(".")[0]):] if nombre.startswith("CAB-") else nombre
    archivos[nuevo] = f
  bundle.files = archivos
  # Mismo formato que los del juego (LZ4HC, bloques tras la cabecera, alineados a 16)
  return bundle.save(packer="original")


def ruta_asset(catalogo, clave):
  return catalogo.json["m_InternalIds"][catalogo.entradas_de(clave)[0][0]]


def main():
  parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
  parser.add_argument("--recursos", default=os.environ.get("KONOFAN_RESOURCES", "/srv/konofd"))
  parser.add_argument("--version", default="4.11.6/2025012110", help="carpeta de bundles/ del cliente")
  parser.add_argument("--imagenes", required=True)
  args = parser.parse_args()
  from PIL import Image

  random.seed(20261129)
  version = Path(args.recursos) / "bundles" / args.version
  salida_version = Path(args.recursos) / "propios" / "bundles" / args.version
  idiomas = sorted(p.name for p in version.iterdir() if p.is_dir())
  reales = [i for i in idiomas if not (version / i).is_symlink()]
  print(f"Idiomas: {idiomas} (con catálogo propio: {reales})")
  imagenes = Path(args.imagenes).expanduser()

  for idioma in reales:
    origen = version / idioma / "Android"
    destino = salida_version / idioma / "Android"
    destino.mkdir(parents=True, exist_ok=True)
    catalogo = Catalogo(origen / "catalog_stable.json")
    for tipo, patron in TIPOS.items():
      clave_plantilla = patron.format(PLANTILLA)
      plantilla_bundle = catalogo.entradas[catalogo.cubos[catalogo.entradas_de(clave_plantilla)[0][2]][1][0]]
      fichero_plantilla = origen / catalogo.json["m_InternalIds"][plantilla_bundle[0]].rsplit("/", 1)[1]
      for panel in PANELES:
        clave = patron.format(panel)
        if clave in catalogo.indice:
          print(f"  {clave}: ya está en el catálogo, no se toca")
          continue
        imagen = next((p for p in (imagenes / f"{panel}_{tipo}.png", imagenes / f"{panel}.png") if p.exists()), None)
        if not imagen:
          print(f"  {clave}: falta la imagen {panel}.png, se queda sin banner")
          continue
        datos = crear_bundle(fichero_plantilla, clave_plantilla, clave, Image.open(imagen))
        nombre = hashlib.md5(datos).hexdigest()
        (destino / f"{nombre}.bundle").write_bytes(datos)
        ruta = ruta_asset(catalogo, clave_plantilla).replace(clave_plantilla, clave)
        catalogo.anadir_bundle(clave_plantilla, nombre, nombre_interno(clave), len(datos), [ruta], [clave])
        print(f"  {clave}: {imagen.name} -> {nombre}.bundle ({len(datos)} bytes)")
    for clave, destino_clave in FONDOS.items():
      if clave not in catalogo.indice:
        catalogo.alias(clave, destino_clave)
        print(f"  {clave}: usa {destino_clave}")
    catalogo.guardar(destino / "catalog_stable.json")
    print(f"  catálogo nuevo: {destino / 'catalog_stable.json'}")

  for idioma in idiomas:
    if (version / idioma).is_symlink() and not (salida_version / idioma).exists():
      (salida_version / idioma).symlink_to(os.readlink(version / idioma))
  print("Hecho.")


if __name__ == "__main__":
  sys.exit(main())
