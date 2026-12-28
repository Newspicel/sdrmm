---
title: Releases
description: Changesets, versioning, desktop bundles, auto-updates, mirrors, and CI secrets.
---

Nightly builds `:nightly` and the `nightly` tag at 03:07 UTC when `main` changes. Its tests repeat every night until they pass; `nightly-tested` marks the last commit that did.

## Cut a release

Add a changeset for each user-visible change, then tag from clean `main`:

```sh
cargo xtask changeset patch "RTL-SDR: keep gain after reconnect"
cargo xtask release --dry-run
cargo xtask release
git push origin v1.2.3
```

`release` derives the bump from `.changeset/` and tags `HEAD` without committing. Features ride out in a patch release, so only a `major` changeset moves the version beyond its last part; CI generates notes with `cargo xtask release-notes 1.2.3`. `cargo xtask set-version` enforces Windows MSI version limits (8-bit major/minor, 16-bit patch, no prerelease).

## Desktop bundles and auto-updates

- **Archives:** `cargo xtask-release dist [--target <triple>]`, `source-dist`, and `link-check <dir>`.
- **Installers:** `cargo xtask desktop --bundles app,dmg` (`deb,rpm,appimage` on Linux; `wix,nsis` on Windows, `nsis` on ARM64; requires `cargo-packager`).
- **Auto-updates:** checks `downloads.sdrmm.com` then GitHub; minisign-signed (`CARGO_PACKAGER_SIGN_PRIVATE_KEY`, manifest via `cargo xtask updater-manifest`).
- **Distribution:** `ghcr.io/newspicel/sdrmm` (amd64/arm64), Homebrew (`sdrmm`, `sdrmm-app`), AUR (`cargo xtask aur`), WinGet (`Newspicel.SDRmm`), R2 `sdrmm` (`downloads.sdrmm.com`), signed APT/RPM (`linux-repo`). Upload denoise models via `scripts/r2-upload.sh denoise/v1 target/denoise-model/*.sdrmmnn`.

<details>
<summary>CI secrets and checklist</summary>

- **Required:** `CLOUDFLARE_API_TOKEN`, `CLOUDFLARE_ACCOUNT_ID`, `TAURI_SIGNING_PRIVATE_KEY` + `_PASSWORD`, `APPLE_*`, `APP_STORE_CONNECT_*`.
- **Optional (skips if unset):** `AUR_SSH_KEY`, `WINGET_TOKEN`, `PACKAGES_GPG_KEY`, `DISCORD_WEBHOOK`.
- **Checklist:** `cargo xtask check`, `test`, `smoke`, `audit`, `desktop`, Docker build, hardware reconnect + SigMF test, tag and verify matrix artifacts (`--version`, `--doctor`).

</details>
