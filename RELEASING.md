# Releasing

1. Commits on `main` follow [Conventional Commits](https://www.conventionalcommits.org). [release-please](https://github.com/googleapis/release-please) keeps a pull request open with the next version and the changelog they add up to: `fix` raises the last number, `feat` the middle one and breaking changes the first. To choose the version yourself, end a commit message with `Release-As: x.y.z`.
2. Merging that pull request tags the version and drafts a release.
3. The release workflow builds `rusttask.exe`, signs it with [minisign](https://jedisct1.github.io/minisign/), checks the signature against `minisign.pub` and publishes the release. If a step fails, the release stays a draft and nobody is offered it. If the cause is outside the code, such as a missing secret, fix it and run the workflow by hand with the tag. If it is in the code, fix it on `main` and release the next version: a tag keeps the code it was made from.

## Setting up, once

The key pair exists: `minisign.pub` is built into the program, and the private key is the `UPDATE_KEY` secret. Keep a backup of the private key somewhere safe. Anyone who has it can sign updates, and installed copies trust only that key: if it is lost or changed, users have to update by hand once.

To make a new pair anyway, with minisign from `winget install jedisct1.minisign` and after moving the old files away:

```powershell
minisign -G -E -W -p minisign.pub -s "$HOME\rusttask-update.key"
Get-Content "$HOME\rusttask-update.key" | gh secret set UPDATE_KEY
```

`-E` makes a key every minisign version can check, and `-W` leaves out the password, so one secret is enough.

In the repository settings, under Actions > General, turn on "Allow GitHub Actions to create and approve pull requests". The repository has to be public for updates to reach anyone.

## Renaming

Installed copies look for `rusttask.exe` and `rusttask.exe.minisig` in this repository's releases, and for a signed comment that reads `rusttask <version>`. After the first release, a rename has to keep publishing those as well.
