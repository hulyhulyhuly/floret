# Security

## Reporting a problem

Please report security problems in private, not in a public issue:
[open a private report](https://github.com/hulyhulyhuly/floret/security/advisories/new)
(*Security → Report a vulnerability* on GitHub). Only the maintainer can read it.

Say which version and which operating system you use, what happens, and how to
make it happen. Floret is maintained by one person in their free time, so an
answer can take some days.

## Supported versions

Only the [latest release](https://github.com/hulyhulyhuly/floret/releases/latest)
gets security fixes. They come as a new version; older versions are not patched.

## What protects an update

Floret can update itself from the releases on GitHub. Every release has a list
of its packages with their sizes and SHA-256 checksums (`latest.json`), and that
list is signed with an Ed25519 key (`latest.json.sig`). Every copy of Floret
contains the matching public key. It checks the signature first, then the size
and the checksum of the package, and installs nothing if one of them is wrong.

So a package that was damaged on the way, or replaced by someone who can change
the files of a release but does not have the key, is not installed.

The signature does **not** protect

- against someone who has the key, or who can change the source code or the
  release workflow;
- the first installation. The installer and the macOS app are not signed with a
  certificate that Windows or Apple knows, so the system may warn about them.

## Checking a download

`SHA256SUMS` in each release lists the checksums of its files. On Linux, this
compares the files you have with the list:

```sh
sha256sum --check --ignore-missing SHA256SUMS
```

`shasum -a 256 <file>` on macOS and `Get-FileHash <file>` in PowerShell on Windows
print the checksum, to compare it yourself. [GitHub's command
line](https://cli.github.com/) tells whether a file was built from this repository:

```sh
gh attestation verify <file> --repo hulyhulyhuly/floret
```

## What Floret does not protect

Notes are plain files on your disk. Floret does not encrypt them, so every
program that runs as you can read them. The same is true for AI tools that you
connect through `floret-cli mcp`; start it with `--read-only` if a tool should
not change your notes.
