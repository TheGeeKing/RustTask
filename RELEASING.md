# Releasing

1. Commits on `main` follow [Conventional Commits](https://www.conventionalcommits.org). [release-please](https://github.com/googleapis/release-please) keeps a pull request open with the next version and the changelog they add up to: `fix` raises the last number, `feat` and breaking changes the middle one until 1.0.
2. Merging that pull request tags the version and drafts a release.
3. The release workflow builds `snaptask.exe`, signs it with [minisign](https://jedisct1.github.io/minisign/), checks the signature against `minisign.pub` and publishes the release. If a step fails, the release stays a draft and nobody is offered it. Fix the cause and run the workflow by hand with the tag.

## Setting up, once

Create the key. Choose a password when asked.

```powershell
winget install jedisct1.minisign
New-Item -ItemType Directory -Force "$HOME\.minisign"
minisign -G -E -f -p minisign.pub -s "$HOME\.minisign\snaptask.key"
```

`-E` makes a key every minisign version can check. Commit `minisign.pub`: it is built into the program, which stays without updates until then.

Give the secret key and its password to GitHub. The second command asks for the password.

```powershell
Get-Content -Raw "$HOME\.minisign\snaptask.key" | gh secret set MINISIGN_SECRET_KEY
gh secret set MINISIGN_PASSWORD
```

Keep a copy of the key and the password somewhere safe. Installed copies only accept releases signed with this key, so losing it means everyone has to download SnapTask again by hand.

In the repository settings, under Actions > General, turn on "Allow GitHub Actions to create and approve pull requests". The repository has to be public for updates to reach anyone.

## Renaming

Installed copies look for `snaptask.exe` and `snaptask.exe.minisig` in this repository's releases, and for a signed comment that reads `snaptask <version>`. After the first release, a rename has to keep publishing those as well.
