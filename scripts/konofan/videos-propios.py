#!/usr/bin/env python3
"""Añade al catálogo de recursos los vídeos de banner del gacha que no lo tienen.

Cada banner del gacha usa la etiqueta `GachaTopMovie<id>`, que agrupa los vídeos
`gacha_cut_<id>_<n>.usm`. Cada vídeo va en su propio bundle (un TextAsset con el USM) y, además de
su nombre y de esa etiqueta, lleva las etiquetas generales de descarga (CRIFiles, CRIMovie,
WhenTapStart, WhenAllAssetsDL). Este script copia un bundle del juego, cambia el USM y los nombres,
y añade las claves al catálogo. Los USM que hemos mirado no van cifrados, así que sirven los de JP.

Parte del catálogo de <recursos>/propios si existe (para conservar los paneles) y, si no, del
original. `paneles-propios.py` parte siempre del original: si se vuelve a ejecutar, hay que ejecutar
este DESPUÉS. Un id que ya esté en el catálogo no se toca, así que se puede repetir.

Con --aplicar escribe además config/gacha-movies.toml con todos los ids GachaTopMovie del catálogo
servido: Axel lo lee al arrancar y deja de mandar el fondo genérico en esos banners (reiniciar Axel).

Vídeos (no van en git): <videos>/<id>/gacha_cut_<id>_<n>.usm
Uso (necesita el venv de paneles-propios.py y estar en su misma carpeta):
  prueba:    videos-propios.py --videos DIR --salida ~/prueba
  de verdad: videos-propios.py --videos DIR --aplicar   (guarda antes una copia del catálogo propio)
Para deshacer: devolver catalog_stable.json.<fecha>.bak y catalog_stable.hash.<fecha>.bak.
"""
import argparse
import hashlib
import importlib.util
import os
import random
import re
import shutil
import sys
import time
from pathlib import Path

PLANTILLA = "gacha_cut_500007_1.usm"
ID_PLANTILLA = "500007"


def cargar_paneles(ruta):
  sys.dont_write_bytecode = True  # no dejar __pycache__ junto a paneles-propios.py
  spec = importlib.util.spec_from_file_location("paneles_propios", ruta)
  modulo = importlib.util.module_from_spec(spec)
  spec.loader.exec_module(modulo)
  return modulo


def crear_bundle(pp, plantilla, nombre, ruta_vieja, ruta_nueva, usm):
  """Copia del bundle de plantilla con otro USM y los nombres cambiados."""
  import UnityPy
  env = UnityPy.load(str(plantilla))
  bundle = env.file
  for obj in env.objects:
    datos = obj.read()
    if obj.type.name == "TextAsset":
      datos.m_Name = nombre
      datos.m_Script = usm.decode("utf-8", "surrogateescape")
      datos.save()
    elif obj.type.name == "AssetBundle":
      datos.m_Name = datos.m_AssetBundleName = f"{pp.nombre_interno(nombre)}.bundle"
      contenedor = [(ruta.replace(ruta_vieja, ruta_nueva), info) for ruta, info in datos.m_Container]
      assert contenedor[0][0] == ruta_nueva, contenedor
      datos.m_Container = contenedor
      datos.save()
  # Unity no carga dos bundles con el mismo nombre interno (CAB-...)
  cab = "CAB-" + hashlib.md5(f"propio-cab-{nombre}".encode()).hexdigest()
  bundle.files = {cab if n.startswith("CAB-") else n: f for n, f in bundle.files.items()}
  return bundle.save(packer="original")


def etiquetas_generales(cat, clave):
  """Claves compartidas con otros vídeos: ni el nombre, ni el GUID, ni la etiqueta de su banner."""
  entrada = cat.cubos[cat.indice[clave]][1][0]
  return [k for k, i in cat.indice.items()
          if entrada in cat.cubos[i][1] and k != clave
          and not re.fullmatch(r"[0-9a-f]{32}|GachaTopMovie\w+", k)]


def leer_videos(carpeta):
  """{id: [ficheros en orden]}; los ids con cortes que faltan o ficheros raros se saltan."""
  videos = {}
  for d in sorted(Path(carpeta).expanduser().iterdir()):
    if not (d.is_dir() and re.fullmatch(r"\d{6}", d.name)):
      continue
    cortes = {}
    for f in d.iterdir():
      m = re.fullmatch(rf"gacha_cut_{d.name}_(\d+)\.usm", f.name)
      if m:
        cortes[int(m.group(1))] = f
    if not cortes:
      continue
    faltan = sorted(set(range(1, max(cortes) + 1)) - set(cortes))
    malos = sorted(n for n, f in cortes.items() if f.read_bytes()[:4] != b"CRID")
    if faltan or malos:
      print(f"  {d.name}: no se añade (faltan cortes {faltan}, sin cabecera CRID {malos})")
      continue
    videos[d.name] = [cortes[n] for n in sorted(cortes)]
  return videos


def escribir_config(cat, ruta):
  """config/gacha-movies.toml: los ids GachaTopMovie del catálogo, para Axel."""
  ids = sorted(m.group(1) for k in cat.indice if (m := re.fullmatch(r"GachaTopMovie(\d+)", k)))
  texto = "# Generado por scripts/konofan/videos-propios.py: vídeos de banner que hay en el catálogo servido\n"
  texto += "ids = [" + ", ".join(f'"{i}"' for i in ids) + "]\n"
  Path(ruta).write_text(texto, encoding="utf-8")
  print(f"{ruta}: {len(ids)} ids (reiniciar Axel para que los use)")


def main():
  ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
  ap.add_argument("--recursos", default=os.environ.get("KONOFAN_RESOURCES", "/srv/konofd"))
  ap.add_argument("--version", default="4.11.6/2025012110", help="carpeta de bundles/ del cliente")
  ap.add_argument("--idioma", default="EN", help="el que tiene catálogo; los demás son enlaces")
  ap.add_argument("--videos", required=True)
  ap.add_argument("--config", default=str(Path(__file__).resolve().parents[2] / "config" / "gacha-movies.toml"))
  ap.add_argument("--paneles", default=str(Path(__file__).resolve().parent / "paneles-propios.py"))
  donde = ap.add_mutually_exclusive_group(required=True)
  donde.add_argument("--salida", help="carpeta de prueba")
  donde.add_argument("--aplicar", action="store_true", help="escribe en <recursos>/propios")
  args = ap.parse_args()

  random.seed(20261130)
  pp = cargar_paneles(args.paneles)
  rec = Path(args.recursos)
  original = rec / "bundles" / args.version / args.idioma / "Android"
  propio = rec / "propios" / "bundles" / args.version / args.idioma / "Android"
  destino = propio if args.aplicar else Path(args.salida).expanduser()
  if not args.aplicar and rec.resolve() in [destino.resolve(), *destino.resolve().parents]:
    ap.error("--salida no puede estar dentro de los recursos servidos; usa --aplicar")
  destino.mkdir(parents=True, exist_ok=True)
  base = (propio if (propio / "catalog_stable.json").exists() else original) / "catalog_stable.json"
  print(f"Catálogo de partida: {base}")

  cat = pp.Catalogo(base)
  generales = etiquetas_generales(cat, PLANTILLA)
  ent = cat.entradas_de(PLANTILLA)[0]
  ruta_vieja = cat.json["m_InternalIds"][ent[0]]
  ent_bundle = cat.entradas[cat.cubos[ent[2]][1][0]]
  plantilla = original / cat.json["m_InternalIds"][ent_bundle[0]].rsplit("/", 1)[1]
  print(f"Plantilla: {plantilla.name}; etiquetas generales: {generales}")

  n_bundles = total = 0
  for ident, ficheros in leer_videos(args.videos).items():
    etiqueta = f"GachaTopMovie{ident}"
    if etiqueta in cat.indice or any(f.name in cat.indice for f in ficheros):
      print(f"  {etiqueta}: ya está (entero o en parte) en el catálogo, no se toca")
      continue
    nuevas = []
    for f in ficheros:
      ruta = ruta_vieja.replace(f"/{ID_PLANTILLA}/", f"/{ident}/").replace(PLANTILLA, f.name)
      datos = crear_bundle(pp, plantilla, f.name, ruta_vieja, ruta, f.read_bytes())
      nombre = hashlib.md5(datos).hexdigest()
      (destino / f"{nombre}.bundle").write_bytes(datos)
      cat.anadir_bundle(PLANTILLA, nombre, pp.nombre_interno(f.name), len(datos), [ruta], [f.name])
      nuevas += cat.cubos[cat.indice[f.name]][1]
      n_bundles += 1
      total += len(datos)
    cat.nueva_clave(etiqueta, list(nuevas))
    for g in generales:
      cat.cubos[cat.indice[g]][1].extend(nuevas)
    print(f"  {etiqueta}: {len(ficheros)} vídeos")
  if not n_bundles:
    print("Nada que añadir: no se toca el catálogo.")
    if args.aplicar:
      escribir_config(cat, args.config)
    return 0

  final = destino / "catalog_stable.json"
  if args.aplicar:
    marca = time.strftime("%Y%m%d-%H%M%S")
    for f in (final, final.with_suffix(".hash")):
      if f.exists():
        shutil.copy2(f, f.with_name(f"{f.name}.{marca}.bak"))
  # Se escribe aparte y se cambia al final; el .hash, el último, que es lo que mira el cliente.
  tmp = destino / "nuevo_catalogo.json"
  cat.guardar(tmp)
  os.replace(tmp, final)
  os.replace(tmp.with_suffix(".hash"), final.with_suffix(".hash"))
  print(f"{n_bundles} bundles, {total / 1e6:.1f} MB. Catálogo: {final}")
  if args.aplicar:
    escribir_config(cat, args.config)
  return 0


if __name__ == "__main__":
  sys.exit(main())
