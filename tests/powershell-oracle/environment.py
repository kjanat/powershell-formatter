"""Launch baseline regeneration with private, checksum-verified Debian packages."""

import hashlib
import os
from pathlib import Path
import platform
import subprocess
import sys
import tempfile
import tomllib

ROOT = Path(__file__).resolve().parents[2]


def extract(cache, directory, config, key):
    version = config[key]
    url = config[key + "_url"]
    digest = config[key + "_sha256"]
    path = cache / digest
    if not path.exists():
        with tempfile.NamedTemporaryFile(dir=cache) as tmp:
            subprocess.run(
                [
                    "curl",
                    "-fsSL",
                    "--retry",
                    "3",
                    "--max-time",
                    "120",
                    "-o",
                    tmp.name,
                    url,
                ],
                check=True,
            )
            verify(Path(tmp.name), digest)
            try:
                os.link(tmp.name, path)
            except FileExistsError:
                pass  # Another invocation populated the cache first.
    verify(path, digest)
    actual = subprocess.check_output(
        ["dpkg-deb", "-f", path, "Version"], text=True
    ).strip()
    if actual != version:
        raise SystemExit(f"Expected {key} {version}, got {actual}")
    subprocess.run(["dpkg-deb", "-x", path, directory], check=True)


def verify(path, digest):
    with path.open("rb") as stream:
        if hashlib.file_digest(stream, "sha256").hexdigest() != digest:
            raise SystemExit(f"Incorrect SHA-256 for {path}, refusing to extract")


def main(command):
    if platform.system() != "Linux" or platform.machine() != "x86_64":
        raise SystemExit("Run baseline regeneration on Linux x64 (e.g. in WSL)")
    with (ROOT / "mise.toml").open("rb") as stream:
        config = tomllib.load(stream)["vars"]
    comparison = command[0] == "--comparison"
    if comparison:
        command = command[1:]
        for suffix in ("", "_url", "_sha256"):
            config["oracle_icu" + suffix] = config["comparison_icu" + suffix]
    icu = config["oracle_icu"]
    locale = config["oracle_culture"].replace("-", "_") + ".UTF-8"
    cache = Path(os.getenv("XDG_CACHE_HOME", Path.home() / ".cache")) / "pwsh-oracle"
    cache.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(prefix="pwsh-oracle-") as temp:
        extract(cache, temp, config, "oracle_icu")
        extract(cache, temp, config, "oracle_tzdata")
        env = {
            **os.environ,
            **{k.upper(): v for k, v in config.items() if k.startswith("oracle_")},
        }
        env.update(
            ORACLE_PROFILE="comparison" if comparison else "baseline",
            LD_LIBRARY_PATH=f"{temp}/usr/lib/x86_64-linux-gnu",
            DOTNET_ICU_VERSION_OVERRIDE=icu.split("-")[0],
            TZDIR=f"{temp}/usr/share/zoneinfo",
            TZ=config["oracle_zone"],
            LC_ALL=locale,
            LANG=locale,
        )
        return subprocess.run(command, env=env, cwd=ROOT).returncode


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
