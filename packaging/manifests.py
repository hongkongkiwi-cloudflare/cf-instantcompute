"""Generate package manifests from the exact release assets."""
from pathlib import Path
import hashlib
import json
import tomllib

dist = Path("dist")
version = tomllib.loads(Path("Cargo.toml").read_text())["package"]["version"]
repo = "https://github.com/hongkongkiwi-cloudflare/cf-instantcompute"
base = f"{repo}/releases/download/v{version}/"


def digest(name):
    return hashlib.sha256((dist / name).read_bytes()).hexdigest()


exe = "ic-windows-x64.exe"
(dist / "ic.json").write_text(json.dumps({
    "version": version, "homepage": repo,
    "architecture": {"64bit": {"url": base + exe + "#/ic.exe", "hash": digest(exe)}},
    "bin": "ic.exe"
}, indent=2))
formula = f'''class Ic < Formula
  desc "InstantCompute runner controller"
  homepage "{repo}"
  version "{version}"
'''
for system in ("macos", "linux"):
    formula += f"  on_{system} do\n"
    for cpu, arch in (("intel", "x64"), ("arm", "arm64")):
        name = f"ic-{system}-{arch}.tar.gz"
        formula += f'''    on_{cpu} do
      url "{base}{name}"
      sha256 "{digest(name)}"
    end
'''
    formula += "  end\n"
(dist / "ic.rb").write_text(formula + '''  def install
    bin.install "ic"
  end
end
''')
