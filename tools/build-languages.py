"""Check every language of the application, then compile its catalogs.

Usage: python3 tools/build-languages.py [OUTPUT]   (default: build/locale)
Writes OUTPUT/<language>/LC_MESSAGES/<domain>.mo.
"""
import configparser
import gettext
import io
import re
import runpy
import subprocess
import sys
import xml.etree.ElementTree as ET
from pathlib import Path


def variables(text):
    return sorted(re.findall(r"\{[^{}]+\}", text))


def domain(folder):
    """The gettext domain is the Cargo package name (the folder may be named otherwise)."""
    return re.search(r'^name = "(.+)"', (folder / "Cargo.toml").read_text(), re.M).group(1)


def compile_app(folder):
    app = domain(folder)
    extract = runpy.run_path(str(folder / "tools/update-pot.py"))["extract"]
    messages = extract(folder)
    desktop = configparser.ConfigParser(interpolation=None)
    desktop.read(next(folder.glob("data/*.desktop")), encoding="utf-8")
    names = desktop["Desktop Entry"]
    metadata = ET.parse(next(folder.glob("data/*.metainfo.xml")))
    titles = {n.get("{http://www.w3.org/XML/1998/namespace}lang", "en"): n.text
              for n in metadata.findall("name")}
    catalogs = {}
    for po in sorted(folder.glob("po/*.po")):
        code = po.stem
        subprocess.run(["msgcmp", "--no-fuzzy-matching", po, folder / "po" / f"{app}.pot"],
                       check=True)
        data = subprocess.check_output(["msgfmt", "--check-format", "-o", "-", po])
        catalog = gettext.GNUTranslations(io.BytesIO(data))
        if (catalog.gettext(names["Name"]) != names.get(f"Name[{code}]")
                or names.get(f"Name[{code}]") != titles.get(code)
                or catalog.pgettext("language autonym", "English") == "English"):
            raise ValueError(f"{po}: wrong language or application name")
        for context, key, plural in messages:
            if plural:
                # Also cover the special cases of Russian and Arabic.
                forms = {catalog.ngettext(key, plural, n) for n in range(202)}
            else:
                forms = {catalog.pgettext(context, key) if context else catalog.gettext(key)}
            for form in forms:
                if variables(form) != variables(key):
                    raise ValueError(f"{po}: wrong placeholders in {form!r}")
        catalogs[code] = data
    if set(catalogs) != titles.keys() - {"en"}:
        raise ValueError(f"{app}: the languages do not match the metadata")
    policy = ET.parse(next(folder.glob("data/*.policy.in"))).find("action")
    for tag in ("description", "message"):
        texts = {n.get("{http://www.w3.org/XML/1998/namespace}lang"): n.text for n in policy.findall(tag)}
        if texts.keys() - {None} != set(catalogs):
            raise ValueError(f"{app}: the Polkit {tag} languages do not match the catalogs")
        for code, text in texts.items():
            if code and names[f"Name[{code}]"] not in text:
                raise ValueError(f"{app}: the Polkit {tag} for {code} lacks the translated name")
    print(app, len(catalogs) + 1, "languages, including English")
    return catalogs


folder = Path(__file__).resolve().parents[1]
output = Path(sys.argv[1]) if len(sys.argv) > 1 else folder / "build" / "locale"
for code, data in compile_app(folder).items():
    dest = output / code / "LC_MESSAGES"
    dest.mkdir(parents=True, exist_ok=True)
    (dest / f"{domain(folder)}.mo").write_bytes(data)
