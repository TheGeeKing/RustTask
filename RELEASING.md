# Releasing

1. Commits on `main` follow [Conventional Commits](https://www.conventionalcommits.org). [release-please](https://github.com/googleapis/release-please) keeps a pull request open with the next version and the changelog they add up to: `fix` raises the last number, `feat` and breaking changes the middle one until 1.0.
2. Merging that pull request tags the version and drafts a release.
3. The release workflow builds `snaptask.exe`, signs it with [minisign](https://jedisct1.github.io/minisign/), checks the signature against `minisign.pub` and publishes the release. If a step fails, the release stays a draft and nobody is offered it. Fix the cause and run the workflow by hand with the tag.

## Setting up, once

From the repository root:

```powershell
winget install jedisct1.minisign
Remove-Item minisign.pub # the placeholder
minisign -G -E -W -p minisign.pub -s "$HOME\snaptask-update.key"
Get-Content "$HOME\snaptask-update.key" | gh secret set UPDATE_KEY
```

`-E` makes a key every minisign version can check, and `-W` leaves out the password, so one secret is enough. If minisign says the key already exists, keep that one: `-f` would overwrite it.

Commit `minisign.pub`: it is built into the program, which stays without updates until then. Back up the private key somewhere safe, since anyone who has the file can sign updates. Installed copies trust only that key: if it is lost or changed, users have to update by hand once.

In the repository settings, under Actions > General, turn on "Allow GitHub Actions to create and approve pull requests". The repository has to be public for updates to reach anyone.

## Renaming

Installed copies look for `snaptask.exe` and `snaptask.exe.minisig` in this repository's releases, and for a signed comment that reads `snaptask <version>`. After the first release, a rename has to keep publishing those as well.
