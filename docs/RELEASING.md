# Releasing Floret

For the owner of the repository. A release is made by pushing a tag; the workflow
[`release.yml`](../.github/workflows/release.yml) does the rest.

## Once, before the first release

1. Create the environment `release` under *Settings → Environments*. Under
   *Deployment branches and tags*, allow only the branch `main` (for rehearsals)
   and the tags `v*`.
2. Add the private update key to that environment as the secret
   `FLORET_UPDATE_KEY`. Do not add it as a repository secret, which every workflow
   could read.
3. Keep a second copy of the key outside GitHub, for example in a password
   manager. GitHub never shows a secret again.

## Making a release

All changes go through a pull request, as usual.

1. **Version.** Set `version` under `[workspace.package]` in `Cargo.toml`, then run
   `cargo check --workspace` so that `Cargo.lock` follows.
2. **Changelog.** In `CHANGELOG.md`, rename `[Unreleased]` to the version and the
   date, add a new empty `[Unreleased]` above it, and update the links at the end
   of the file. Write it for users: this text becomes the release notes.
3. **Licenses.** Regenerate `THIRD-PARTY-LICENSES.txt` if `Cargo.lock` has changed
   since the last release; see [below](#regenerating-the-licenses).
4. **Merge** the pull request into `main`.
5. **Rehearse**, if packaging or the workflow has changed: *Actions → Release → Run
   workflow* on `main`. This does everything except publishing. The files are in
   the artifact `release` of the run, for 14 days. With them, you can
   [try the update](#trying-an-update-before-publishing-it).
6. **Tag** the commit on `main`, with a `v` in front of the version:

   ```sh
   git switch main
   git pull
   git tag -a v1.0.1 -m "Floret 1.0.1"
   git push origin v1.0.1
   ```

For a preview, use a version such as `1.1.0-rc.1` in `Cargo.toml` and `v1.1.0-rc.1`
as the tag. It becomes a pre-release: installed copies are not told about it, and
the link to the latest release does not change. It may have a section of its own
in the changelog; otherwise the notes of `1.1.0` are used.

## What the workflow does

| Job | What it does |
| --- | --- |
| `version` | Checks that the tag is the version in `Cargo.toml`, that the tagged commit is on `main`, and that the changelog has a section for the version. |
| `checks` | Runs all of CI on the tagged commit. |
| `build` | Builds the packages with `cargo xtask package` on Windows, macOS and Linux, and tries them out: installs and uninstalls the Windows version, unpacks the others, opens the disk images. |
| `sign` | Checks that all packages are there, writes `latest.json`, signs it, and writes `SHA256SUMS`. The only job that sees the key. |
| `attest` | Records on GitHub which commit and workflow the files come from. |
| `publish` | Creates a draft, uploads everything, and publishes it once all files have arrived. The only job that may write to the repository. Not part of a rehearsal. |

If a job fails, nothing is published. *Re-run failed jobs* is enough for a
network error; it replaces a draft that is left over. For anything that needs a
change in the code, delete the tag, merge the fix and tag again:

```sh
git push --delete origin v1.0.1
git tag --delete v1.0.1
```

Never do that after the release is published, because people already have those
files. Make a new version instead.

## When GitHub has no Mac free

Now and then GitHub has no free Mac with Apple silicon (`macos-latest`). A job that
needs one is cancelled after 15 minutes of waiting. *Re-run failed jobs* asks again.
If that does not help, let these jobs use the Macs with an Intel processor, which
are less in demand:

```sh
gh variable set MACOS_RUNNER --body macos-15-intel
gh variable delete MACOS_RUNNER    # back to the usual ones
```

This applies to new runs: the checks of pull requests, and the package for macOS. An
Intel Mac can build that package but not start it, because it is for Apple silicon;
the workflow says so in a warning. So rehearse such a release, and try the package of
the rehearsal on a Mac with Apple silicon before you set the tag.

The variable has to name one of GitHub's own machines, never a self-hosted one.

## Trying an update before publishing it

`FLORET_UPDATE_URL` makes Floret ask another place than GitHub. That place has to
have the files under the same paths, and they have to be signed with the release key
all the same, so only the files of a rehearsal will do, not packages that you built
yourself. You also need an older version from a package: a copy built with plain
`cargo build` never installs an update, and one with the same or a higher version
finds nothing new.

1. Download the files of the rehearsal and serve them, here for version 1.0.1 (on
   Windows, in Git Bash):

   ```sh
   gh run download <run-id> --name release --dir release
   mkdir -p site/releases/latest/download site/releases/download/v1.0.1
   cp release/latest.json release/latest.json.sig site/releases/latest/download/
   cp release/floret-1.0.1-* site/releases/download/v1.0.1/
   python3 -m http.server 8000 --bind 127.0.0.1 --directory site
   ```

2. Get the archive of the older version (`.zip`, `.app.tar.gz` or `.tar.gz`) with
   `gh release download`, and unpack it into an empty folder. This leaves your
   installed Floret as it is.
3. Quit the Floret that is running; there can be only one. Then start the old one,
   with a folder of its own for the notes:

   ```sh
   # macOS: Floret.app/Contents/MacOS/floret, Linux: floret/bin/floret
   FLORET_UPDATE_URL=http://127.0.0.1:8000 <program> --home "$PWD/notes"
   ```

   ```powershell
   $env:FLORET_UPDATE_URL = "http://127.0.0.1:8000"
   .\floret.exe --home "$PWD\notes"
   ```

4. *Settings → General → Check Now*, *Update*, *Restart Now*. Floret starts again and
   says that it is now the new version.

If the rehearsal had no key, it has no `latest.json`, and there is nothing to try.

## Checking afterwards

- The [latest release](https://github.com/hulyhulyhuly/floret/releases/latest) is
  the new one and has eight files: five packages, `latest.json`,
  `latest.json.sig` and `SHA256SUMS`.
- An installed copy of the version before finds the update and installs it. Try
  this on at least one computer.
- A download has provenance:
  `gh attestation verify <file> --repo hulyhulyhuly/floret`.

If a release turns out to be broken, mark the one before as the latest
(`gh release edit v1.0.0 --latest`), so that installed copies are no longer
offered the broken one. Then release a fixed version with a higher number.

## Regenerating the licenses

`THIRD-PARTY-LICENSES.txt` is part of every package. It is written by
[cargo-about](https://github.com/EmbarkStudios/cargo-about) from
[`about.toml`](../about.toml) and [`about.hbs`](../about.hbs):

```sh
cargo install --locked cargo-about --version 0.9.3
cargo fetch --locked
cargo about generate --workspace --offline --locked --fail about.hbs |
  tr -d '\r' > THIRD-PARTY-LICENSES.txt
```

On Windows, run this in Git Bash; PowerShell may change the encoding. It takes
about a minute.

The run fails if a crate has a license that `about.toml` does not accept. Read that
license before you add it: Floret ships as one MIT-licensed program, so
anything that wants the whole program under its own terms (GPL, AGPL) must stay
out.

cargo-about only sees crates. If `Cargo.lock` has a new version of
`gpui-kit-assets` (icons) or `two-face` (syntax definitions), compare the parts of
`about.hbs` that were written by hand with the new crate:

- `LICENSE-LUCIDE` in `gpui-kit-assets`;
- the
  [list of notices](https://github.com/CosmicHorrorDev/two-face/blob/v0.4.5/generated/acknowledgements_full.md)
  of `two-face`, at the tag of its version.

The part about fonts belongs to the files in `assets/fonts`, which come with their
licenses.

## The update key

Floret installs an update only if `latest.json` is signed with the private key
that matches the public key in the program. [SECURITY.md](../SECURITY.md) explains
what this protects. The private key is in two places: the secret
`FLORET_UPDATE_KEY` of the environment `release`, and your own copy.

**If the key is lost** (the secret is gone and there is no copy), installed copies
cannot be updated from inside the app any more. Make a new pair of keys, put the
new public key into the source code, release a new version, and ask people in the
release notes to install it by hand once. After that, updates work again.

**If the key has leaked**, whoever has it can sign a false update. They still need
a way to deliver it, such as write access to the releases. So, in this order:

1. Make sure that nobody else can write to the repository: change the password,
   end other sessions, and revoke tokens you do not know.
2. Compare the files of the latest release with its `SHA256SUMS` and check their
   provenance. Delete a release that you did not make.
3. Make a new pair of keys and put the new public key into the source code.
4. Release that version signed with the **old** key, which is still in the
   environment. Installed copies accept no other, and from then on they trust
   only the new key.
5. Replace the old key in the environment with the new one, and publish a
   [security advisory](https://github.com/hulyhulyhuly/floret/security/advisories)
   that asks everybody to update.
