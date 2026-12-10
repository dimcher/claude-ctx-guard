"""Find and unpack the prebuilt compiled hooks of a release. Used by scripts/rust-binaries.sh.

  prebuilt.py find <releases.json> <repo> <asset-name>
      Prints the download URL of the asset, or exits 1 when no release has it.
  prebuilt.py extract <archive> <dest> <binary>...
      Unpacks only regular files named after a binary, checks each against the archive's
      SHA256SUMS, and prints the names that passed. Exits 1 on a link, a path, an unknown
      entry, a missing sum or a sum that does not match.
"""
import hashlib
import json
import sys
import tarfile
from pathlib import Path

SUMS = "SHA256SUMS"


def download_prefix(repo):
    return f"https://github.com/{repo}/releases/download/"


def asset_url(releases, repo, asset):
    for release in releases:
        if release.get("draft") or release.get("prerelease"):
            continue
        for item in release.get("assets", []):
            url = item.get("browser_download_url", "")
            if item.get("name") == asset and url.startswith(download_prefix(repo)):
                return url
    return None


def find(listing, repo, asset):
    url = asset_url(json.loads(Path(listing).read_text()), repo, asset)
    if not url:
        return 1
    print(url)
    return 0


def checked_members(archive, allowed):
    members = {}
    for member in archive.getmembers():
        if not member.isreg() or member.name not in allowed or member.name in members:
            raise ValueError(f"unexpected entry {member.name!r}")
        members[member.name] = member
    if SUMS not in members:
        raise ValueError("no SHA256SUMS")
    return members


def parse_sums(text):
    sums = {}
    for line in text.splitlines():
        digest, _, name = line.strip().partition("  ")
        if name:
            sums[name] = digest
    return sums


def read_member(archive, member):
    return archive.extractfile(member).read()


def verified_payloads(archive, members):
    sums = parse_sums(read_member(archive, members.pop(SUMS)).decode())
    payloads = {}
    for name, member in members.items():
        data = read_member(archive, member)
        if sums.get(name) != hashlib.sha256(data).hexdigest():
            raise ValueError(f"checksum mismatch for {name}")
        payloads[name] = data
    return payloads


def write_payloads(dest, payloads):
    dest.mkdir(parents=True, exist_ok=True)
    for name, data in payloads.items():
        target = dest / name
        target.write_bytes(data)
        target.chmod(0o755)


def extract(path, dest, binaries):
    allowed = set(binaries) | {SUMS}
    try:
        with tarfile.open(path, "r:gz") as archive:
            payloads = verified_payloads(archive, checked_members(archive, allowed))
    except (OSError, ValueError, tarfile.TarError, UnicodeDecodeError) as error:
        print(f"rejected: {error}", file=sys.stderr)
        return 1
    write_payloads(Path(dest), payloads)
    print(" ".join(sorted(payloads)))
    return 0


def main(argv):
    if len(argv) == 4 and argv[0] == "find":
        return find(*argv[1:])
    if len(argv) >= 3 and argv[0] == "extract":
        return extract(argv[1], argv[2], argv[3:])
    print(__doc__, file=sys.stderr)
    return 2


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
