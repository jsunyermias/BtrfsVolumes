"""Keep the version of the application the same everywhere.

Usage:
  python3 tools/version.py                 print the version (from Cargo.toml)
  python3 tools/version.py check [X.Y.Z]   check every file agrees (and with X.Y.Z)
  python3 tools/version.py set X.Y.Z       write X.Y.Z everywhere, with a new
                                           release entry in the metainfo and the RPM changelog

The version is in Cargo.toml, Cargo.lock, po/*.pot, data/*.metainfo.xml (newest release),
packaging/*.spec and packaging/PKGBUILD.
"""
import datetime
import re
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
PACKAGE = re.search(r'^name = "(.+)"', (ROOT / "Cargo.toml").read_text(), re.M).group(1)


def files():
    return {
        "Cargo.toml": (ROOT / "Cargo.toml", r'(?m)^(version = ")([^"]+)(")'),
        "Cargo.lock": (ROOT / "Cargo.lock", rf'(name = "{re.escape(PACKAGE)}"\nversion = ")([^"]+)(")'),
        "pot": (ROOT / "po" / f"{PACKAGE}.pot", rf'(Project-Id-Version: {re.escape(PACKAGE)} )([^\\]+)()'),
        "metainfo": (next(ROOT.glob("data/*.metainfo.xml")), r'(<release version=")([^"]+)(")'),
        "spec": (next(ROOT.glob("packaging/*.spec")), r'(?m)^(Version:\s+)(\S+)()'),
        "PKGBUILD": (ROOT / "packaging" / "PKGBUILD", r'(?m)^(pkgver=)(\S+)()'),
    }


def versions():
    return {name: re.search(pattern, path.read_text()).group(2)
            for name, (path, pattern) in files().items()}


def check(expected=None):
    found = versions()
    wanted = expected or found["Cargo.toml"]
    wrong = {k: v for k, v in found.items() if v != wanted}
    if wrong:
        sys.exit(f"Version {wanted} expected; found {wrong}")
    print(wanted)


def set_version(new):
    if not re.fullmatch(r"\d+\.\d+\.\d+", new):
        sys.exit("The version must be X.Y.Z")
    if new == versions()["Cargo.toml"]:
        check(new)
        return
    today = datetime.date.today()
    for name, (path, pattern) in files().items():
        text = path.read_text()
        if name == "metainfo":
            # A new release entry, newest first
            text = text.replace("<releases>", f'<releases>\n    <release version="{new}" date="{today}"/>', 1)
        else:
            text = re.sub(pattern, lambda m: m.group(1) + new + m.group(3), text, count=1)
        if name == "spec":
            text = re.sub(r"(?m)^(Release:\s+)\d+", r"\g<1>1", text, count=1)
            entry = f"* {today:%a %b %d %Y} jsunyermias - {new}-1\n- Version {new}\n\n"
            text = text.replace("%changelog\n", "%changelog\n" + entry, 1)
        if name == "PKGBUILD":
            text = re.sub(r"(?m)^pkgrel=\d+", "pkgrel=1", text, count=1)
        path.write_text(text)
    check(new)


args = sys.argv[1:]
if not args:
    print(versions()["Cargo.toml"])
elif args[0] == "check" and len(args) <= 2:
    check(args[1] if len(args) == 2 else None)
elif args[0] == "set" and len(args) == 2:
    set_version(args[1])
else:
    sys.exit(__doc__)
