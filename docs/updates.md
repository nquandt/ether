# Releases and updates

## Releases

A tag `v<version>` (for example `v0.2.0`) runs `.github/workflows/release.yml` on GitHub-hosted runners:

1. The tag must match the workspace version in `Cargo.toml` (`[workspace.package] version`), or the release stops.
2. The web app is built once (`web/dist`).
3. `ether` is built in release mode for each target, and packed with the web app:

| Target | Runner | Archive |
| --- | --- | --- |
| `x86_64-pc-windows-msvc` | `windows-latest` | `ether-<version>-<target>.zip` |
| `x86_64-unknown-linux-gnu` | `ubuntu-22.04` | `ether-<version>-<target>.tar.gz` |
| `aarch64-unknown-linux-gnu` | `ubuntu-22.04-arm` | `ether-<version>-<target>.tar.gz` |
| `aarch64-apple-darwin` | `macos-latest` | `ether-<version>-<target>.tar.gz` |

   Each archive holds one folder, `ether-<version>-<target>/`, with `ether` (or `ether.exe`) and `web/dist`.

4. The Linux x86_64 binary of the release writes the manifest and signs it (`ether release manifest`, `ether release sign`), then checks the signature with the key pinned in that same binary (`ether release verify`). A release whose key the binary does not pin stops here.
5. The archives, `ether-release.json` and `ether-release.json.sig` become assets of the GitHub release of the tag. A version with a pre-release part (`v0.2.0-rc.1`) is a preview release and is marked as a pre-release on GitHub.

### The manifest

`ether-release.json`:

```json
{
  "version": "0.2.0",
  "channel": "stable",
  "published": "2026-12-20T10:00:00Z",
  "notes_url": "https://github.com/nquandt/ether/releases/tag/v0.2.0",
  "artifacts": [
    {
      "target": "x86_64-pc-windows-msvc",
      "url": "ether-0.2.0-x86_64-pc-windows-msvc.zip",
      "sha256": "…64 hex digits…",
      "size": 12345678
    }
  ]
}
```

- `channel` is `preview` for a version with a pre-release part, else `stable`. A manifest whose channel does not match its version is refused.
- `url` is relative to the manifest (the file name next to it), so a copy of the release folder works anywhere and the signature stays valid. A full URL is allowed too.
- `ether-release.json.sig` is the Ed25519 signature over the exact bytes of `ether-release.json`, in base64 on one line.

### Keys

- The private key is the 32-byte Ed25519 seed, in base64 on one line. The same text is the GitHub secret `ETHER_RELEASE_SIGNING_KEY`.
- The public key is the 32-byte Ed25519 public key in base64.
- A node trusts a manifest that any trusted key signed: the upstream keys pinned in the binary (`UPSTREAM_KEYS` in `crates/ether/src/release.rs`) and the extra keys of its deployment (a company that vets and re-signs releases). A build with no pinned key trusts only the deployment's keys.

Commands (the same in CI, on a release computer and for mirrors):

```
ether release keygen --out <dir>          # writes <dir>/ether-release.key (owner only) and .pub; prints the public key only
ether release manifest --dir <dir>        # lists the archives in <dir> into <dir>/ether-release.json
ether release sign --manifest <file> --key <keyfile>     # or --key-env <VAR>; writes <file>.sig
ether release verify --manifest <file> [--key <public key>]... [--no-upstream]
```

### Release key: one-time setup

On the owner's computer (not a shared one):

1. `ether release keygen --out <a private folder>`. It prints the public key. The private key file is readable by you only (mode 0600; on Windows, an access list with your account only).
2. Put the private key into the repository secret, from the file, so it never shows on screen: `gh secret set ETHER_RELEASE_SIGNING_KEY -R nquandt/ether < <a private folder>/ether-release.key`
3. Put the public key into `UPSTREAM_KEYS` in `crates/ether/src/release.rs`, run `cargo test -p ether release` (the test checks every pinned key), and merge it. Releases built after that commit accept manifests signed with the key.
4. Keep the private key file offline (a password manager or an encrypted drive). With it lost, make a new pair, pin both public keys for one release, then remove the old one.

Rotation: add the new public key next to the old one, release, switch the secret, release again, then remove the old key.

### Code signing

The archives are not code-signed yet (no Authenticode on Windows, no Developer ID or notarization on macOS). The Ed25519 manifest proves where a release comes from for the updater; a person who downloads an archive by hand sees the OS's warning for an unsigned program.
