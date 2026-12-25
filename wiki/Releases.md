# Releases

Published builds are on the [Releases page](../releases). Maintainer process: [`RELEASING.md`](../blob/HEAD/RELEASING.md). This page helps pick a file, understand its contents, and upgrade without losing configuration.

## Which file?

| You have | Pick |
| --- | --- |
| Windows 10/11 x64 | `hodeco-<version>-windows-x86_64.zip` |
| Windows on ARM | `hodeco-<version>-windows-aarch64.zip` |
| Normal Linux x64 | `linux-x86_64.tar.gz`, or `amd64.deb` |
| 64-bit Raspberry Pi / ARM server | `linux-aarch64.tar.gz`, or `arm64.deb` |
| Raspberry Pi 1 / Zero / 32-bit Raspberry Pi OS (ARMv6) | `linux-armv6.tar.gz` |
| 32-bit ARMv7 Linux (Debian/Ubuntu armhf) | `linux-armv7.tar.gz`, or `armhf.deb` |
| Minimal container or older distro | `linux-x86_64-musl.tar.gz` or `linux-aarch64-musl.tar.gz` |

`.tar.gz` files are portable archives; `.deb`/`.rpm` are system-wide packages.

## Supported targets

| Platform | Target | Portable | Package |
| --- | --- | --- | --- |
| Windows x64 (static CRT) | `x86_64-pc-windows-msvc` | `.zip` | — |
| Windows ARM64 (static CRT) | `aarch64-pc-windows-msvc` | `.zip` | — |
| Linux x64 (glibc) | `x86_64-unknown-linux-gnu` | `.tar.gz` | `.deb`, `.rpm` |
| Linux ARM64 (glibc) | `aarch64-unknown-linux-gnu` | `.tar.gz` | `.deb`, `.rpm` |
| Linux x64 (static) | `x86_64-unknown-linux-musl` | `.tar.gz` | — |
| Linux ARM64 (static) | `aarch64-unknown-linux-musl` | `.tar.gz` | — |
| Linux ARMv7 (glibc) | `armv7-unknown-linux-gnueabihf` | `.tar.gz` | `.deb`, `.rpm` |
| Linux ARMv6 (static) | `arm-unknown-linux-musleabihf` | `.tar.gz` | — |

- Windows builds link the MSVC C runtime statically; no Visual C++ Redistributable needed.
- Musl builds are fully static and do not depend on host glibc.
- ARMv6 is for Raspberry Pi 1, Zero, Zero W, and 32-bit Raspberry Pi OS (ARMv6 userland).
- ARMv7 requires an ARMv7 userland (for example Debian/Ubuntu armhf) and will not run on ARMv6 systems.

## After download

Portable archive:

```powershell
# Windows
Expand-Archive hodeco-<version>-windows-x86_64.zip -DestinationPath hodeco
cd hodeco\hodeco-<version>-windows-x86_64
.\hodeco.exe run
```

```sh
# Linux
tar -xzf hodeco-<version>-linux-x86_64.tar.gz
cd hodeco-<version>-linux-x86_64
./hodeco run --config config.yaml
```

Then open <http://127.0.0.1:8180/>. First-run checklist and serial setup: [Getting Started](Getting-Started).

Windows service from an elevated prompt:

```text
hodeco install
hodeco start
```

Service runs as `LocalSystem`; explicit `--config` is converted to an absolute path at install.

## Archive contents

Portable archives are named `hodeco-<version>-<label>` and contain:

```text
hodeco(.exe)
site/                     # raw web assets plus .br and .gz sidecars
config.yaml               # Linux archives only; portable relative paths
README.md
CHANGELOG.md
LICENSE-MIT
LICENSE-APACHE
THIRD-PARTY-LICENSES.md
THIRD-PARTY-LICENSES-UI.md
```

- Web assets ship raw plus Brotli and gzip sidecars; raw files are fallback for clients accepting neither encoding.
- Licenses are application-level files, not inside `site/`.
- Default static dir: `./site` under `workingDir` on Windows; `/usr/share/hodeco/site` on Linux.
- Windows archive works with default working directory (executable directory).
- Linux archive config sets working directory, logs, history directories, and static directory relative to the extracted folder. Run from that folder with `--config config.yaml`.

## Packages

For glibc Linux targets, `.deb` and `.rpm` install:

```text
/etc/hodeco/config.yaml
/usr/bin/hodeco
/usr/lib/systemd/system/hodeco.service
/usr/lib/sysusers.d/hodeco.conf
/usr/share/hodeco/site/
/usr/share/doc/hodeco/
```

- `/usr/share/doc/hodeco/` contains app licenses and both third-party notices (`THIRD-PARTY-LICENSES.md`, `THIRD-PARTY-LICENSES-UI.md`).
- `/etc/hodeco/config.yaml` is a package config file; local edits survive upgrades.
- Runtime data lives under `/var/lib/hodeco/{messages,tasks,states,things}`.
- Device labels live in `things.yaml`; protocol definitions are compiled into protocol crates.

Install:

```sh
sudo apt install ./hodeco_<version>_amd64.deb
sudo dnf install ./hodeco-<version>-1.x86_64.rpm
```

RPM uses Fedora/RHEL dependency names (`glibc`, `libgcc`, `systemd`). On distributions with different names, use a static musl archive.

Package behavior:

- Creates/repairs the `hodeco` system user/group, adds it to `dialout`, `uucp`, `plugdev` when present.
- Prepares `/etc/hodeco`, `/var/log/hodeco`, and `/var/lib/hodeco/{messages,tasks,states,things}` ownership.
- Enables and starts `hodeco.service` on fresh install; on upgrade stops running service, replaces files, restarts only if it was running.
- Package-owned units are left alone by `hodeco install`/`uninstall`; use the package manager.
- `/etc/hodeco` is group-writable by `hodeco` for config/catalog write-back.
- Uninstalling stops/disables the unit but keeps `hodeco` user and data directories for reinstall.

```sh
sudo systemctl status hodeco
sudo systemctl restart hodeco
```

Portable archive service install: `hodeco install`; default config path `/etc/hodeco/config.yaml`; see [Getting Started](Getting-Started#install-as-a-service).

## Upgrading

**Packages:** use the package manager. It stops the running service, replaces files, restarts only if running. `/etc/hodeco/config.yaml` is preserved.

**Portable archive:**

1. Stop the old process/service.
2. Extract the new archive to a new directory.
3. Copy `config.yaml` and the six catalogs (`services.yaml`, `tasks.yaml`, `schedules.yaml`, `commands.yaml`, `states.yaml`, `things.yaml`).
4. Copy history directories if you want to preserve history and latest values: `messages/`, `tasks/`, `states/`, `things/`.
5. Start the new binary with the same `--config`. Keep relative layout or switch to absolute paths before moving.

For breaking changes and migration notes, see [`CHANGELOG.md`](../blob/HEAD/CHANGELOG.md). API compatibility is tracked by `server.info.apiVersion` (`1.0`).

## Portable archive notes

- Generated `log/` and history directories live next to the binary when using the Linux portable config.
- Portable `config.yaml` uses relative paths and is for foreground runs from the extracted directory.
- ARMv6 build is portable-only; use the manual installer for a systemd unit.
- For a systemd unit from a portable directory, create a config with absolute paths and pass it to the installer:

```sh
sudo ./hodeco install --config /path/to/config.yaml
sudo hodeco start
```

The installer uses the current executable path in the unit, so install from the location where the binary should stay. The service account must traverse and write configured working, log, message, task, state, and Thing history paths.

## Verifying downloads

Each release includes `SHA256SUMS`:

```sh
sha256sum --check SHA256SUMS
```

Windows:

```powershell
Get-FileHash .\hodeco-<version>-windows-x86_64.zip -Algorithm SHA256
```

## Versioning

- Release tags are `v<version>` and must match workspace versions (`Cargo.toml` and `hodeco-ui/Cargo.toml`).
- Pre-release tags such as `v0.6.0-rc.1` are marked pre-release on GitHub.
- GitHub release notes are the matching `CHANGELOG.md` section.
- API compatibility uses `server.info.apiVersion` (`1.0`).

## Release history

Full dated history, breaking changes, and protocol notes live in [`CHANGELOG.md`](../blob/HEAD/CHANGELOG.md). Each tagged release uses the matching changelog section as release notes.

## Related pages

- [Getting Started](Getting-Started) — first run and service installation.
- [Configuration](Configuration) — files to keep across upgrades.
- [Persistence](Persistence) — what survives restart and what to back up.
- [Things](Things) — `things.yaml` catalog.
- [Development](Development) — building from source.
