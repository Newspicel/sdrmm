---
title: Install
description: Install the desktop app for a local radio or the server for a remote machine.
---

## Desktop app

Get an installer on the [download page](/download):

| Platform | Packages |
|---|---|
| macOS | `.dmg` (Apple silicon, Intel), `brew install sdrmm-app` |
| Linux | `.deb`, `.rpm`, `.AppImage` (x86-64, ARM64), APT, DNF, Nix |
| Windows | `.msi` / `.exe` (x86-64), `.exe` (ARM64) |

The desktop app binds a random loopback port reachable only on the local machine.

## Portable server

Unpack the `sdrmm` archive from the [download page](/download) (or `brew install sdrmm`), run `./sdrmm` (`sdrmm.exe` on Windows), and open `http://localhost:8080`. On Debian, Ubuntu, and Fedora, install `sdrmm` via APT or DNF to run it as a [system service](../server/deployment.md#as-a-system-service).

Pass `--bind 0.0.0.0:8080` for LAN access. SDRmm generates a [token](../server/configuration.md#token) and enables [HTTPS](../server/configuration.md#https-and-webtransport). For Docker setup, see [Deployment](../server/deployment.md#docker-compose).

## Nix

The flake exports `sdrmm-desktop`, `sdrmm`, and `default` for x86-64 and ARM64 Linux. From a checkout, run `pnpm --dir web build`, then `nix build path:.`.

<details>
<summary>NixOS override for SoapySDR plugins and SDRplay</summary>

Pass extra SoapySDR modules in `soapyPlugins`. For SDRplay, enable `services.sdrplayApi` and pass unfree `pkgs.sdrplay` as `sdrplayApi`:

```nix
environment.systemPackages = [
  (inputs.sdrmm.packages.${pkgs.stdenv.hostPlatform.system}.sdrmm.override {
    soapyPlugins = with pkgs; [ soapybladerf soapyremote ];
  })
];

hardware.rtl-sdr.enable = true;
users.users.your-user.extraGroups = [ "plugdev" ];
```

</details>

## Stable and nightly

Use stable releases for daily use. Desktop builds self-update on macOS, Windows, and Linux AppImage; APT, DNF, and Nix update through the package manager. [Nightly builds](https://github.com/Newspicel/sdrmm/releases/tag/nightly) track `main` and do not self-update.

> [!WARNING]
> Databases opened by a newer build cannot be downgraded. Back up `sdrmm.db` before running nightly builds.
