"""Exercise the translation tools from a versioned source tree outside the checkout."""
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path

root = Path(__file__).resolve().parents[1]
version = subprocess.check_output([sys.executable, root / "tools/version.py", "check"], text=True).strip()
repo = next((root / "data").glob("*.desktop")).stem.split(".")[-1]
domain = next((root / "po").glob("*.pot")).stem
with tempfile.TemporaryDirectory() as work:
    tree = Path(work) / f"{repo}-{version}"
    tree.mkdir()
    for folder in ("tools", "src", "po", "data"):
        shutil.copytree(root / folder, tree / folder)
    shutil.copyfile(root / "Cargo.toml", tree / "Cargo.toml")
    for tool in ("update-pot.py", "build-languages.py"):
        subprocess.run([sys.executable, "-B", f"tools/{tool}"], cwd=tree, check=True)
    if list((tree / "po").glob("*.pot")) != [tree / "po" / f"{domain}.pot"]:
        sys.exit("Unexpected gettext template name")
    template = (tree / "po" / f"{domain}.pot").read_text()
    if f"Project-Id-Version: {domain} {version}\\n" not in template:
        sys.exit("Incorrect gettext template version")
    for catalog in (tree / "po").glob("*.po"):
        path = tree / "build/locale" / catalog.stem / "LC_MESSAGES" / f"{domain}.mo"
        if not path.is_file():
            sys.exit(f"Missing catalog: {path}")
