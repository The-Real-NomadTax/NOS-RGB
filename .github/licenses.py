"""Prints the licenses of every Rust package built into the app, as most of them ask for."""
import json, pathlib, subprocess

command = ["cargo", "metadata", "--locked", "--format-version=1", "--filter-platform=x86_64-unknown-linux-gnu"]
texts = {}
for package in json.loads(subprocess.run(command, check=True, capture_output=True).stdout)["packages"]:
    if package["name"] == "nos-control":
        continue
    folder, files = pathlib.Path(package["manifest_path"]).parent, []
    # A package from a git repository with several often has its license at the top of that.
    for place in [folder, *folder.parents][: 4 if (package["source"] or "").startswith("git") else 1]:
        files = sorted(f for f in place.iterdir() if f.is_file() and f.name.upper().startswith(("LICENSE", "LICENCE", "COPYING", "NOTICE", "UNLICENSE")))
        if files:
            break
    text = "\n\n".join(f.read_text(errors="replace").strip() for f in files) or "(The package comes without a license text.)"
    by = ", ".join(a.split(" <")[0] for a in package["authors"])
    texts.setdefault(text, []).append(f"{package['name']} {package['version']} ({package['license'] or 'see below'})" + (f", by {by}" if by else ""))
for text, names in texts.items():
    print("=" * 80, *sorted(names), "-" * 80, text, "", sep="\n")
