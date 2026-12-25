# Getting Started

This page takes you from a release archive, package, or source checkout to a running gateway talking to your controller.

By the end you will have:

- hodeco running on `http://127.0.0.1:8180/`;
- the web UI loaded;
- at least one Z-Wave or ZigBee service connected;
- frames appearing in Messages.

You do not need Rust for a release, and you need no configuration file before first start. Windows archives use platform defaults; Linux archives and packages include a ready-to-run config.

## Before you start

You need:

- a Z-Wave or ZigBee (Ember EZSP) serial controller;
- an always-on machine (Raspberry Pi, mini-PC, Windows box);
- permission to open the serial port and write config/data directories;
- a browser on the same machine or network.

### Find the serial port

Use the OS, or let **Networks > Discovery** probe ports when you know protocol and baud rate. Discovery is a port scan, not device pairing. A ZigBee probe includes coordinator reset and EZSP version negotiation, so each port can take a few seconds.

**Windows:** Device Manager → **Ports (COM & LPT)**, or:

```powershell
Get-CimInstance Win32_SerialPort | Select-Object DeviceID, Description
```

**Linux:** prefer stable by-id paths:

```sh
ls -l /dev/serial/by-id/
ls /dev/ttyUSB* /dev/ttyACM*
```

`/dev/ttyUSB0` and `/dev/ttyACM0` are typical, but numbers can change after replug. Use `/dev/serial/by-id/...` in permanent configs.

**Permissions:** the hodeco account must open the port. On Linux usually membership in `dialout`, `uucp`, or `plugdev`. Packages create the `hodeco` service account; for manual installs, add your user and sign out/in.

### Choose a path

| Path | Best for |
| --- | --- |
| Release archive | Quick look, portable install, Windows. |
| `.deb` / `.rpm` | System-wide Linux install with systemd service. |
| Source | Development, custom build, unpackaged platform. |

All end at a gateway on `http://127.0.0.1:8180/` serving the web UI.

## Path 1: run a release

Download from [Releases](../releases) and extract. The archive contains the backend, built web UI in `site/`, and license files.

**Windows:**

```powershell
Expand-Archive hodeco-<version>-windows-x86_64.zip -DestinationPath hodeco
cd hodeco\hodeco-<version>-windows-x86_64
.\hodeco.exe run
```

**Linux portable:**

```sh
tar -xzf hodeco-<version>-linux-x86_64.tar.gz
cd hodeco-<version>-linux-x86_64
./hodeco run --config config.yaml
```

`run` starts the gateway in the foreground. Leave it running and open <http://127.0.0.1:8180/>. Default bind is `0.0.0.0`, so another machine uses the host address, for example <http://192.168.1.5:8180/>.

- **Windows:** default static directory is `<working_dir>\site`; bundled UI works automatically.
- **Linux portable:** included `config.yaml` keeps working directory, logs, history, and `site/` next to the binary.
- **System packages:** UI at `/usr/share/hodeco/site`, matching Linux defaults.

For API-only use, point `httpServer.static.dir` at an empty directory; the UI reports a missing index.

## First-run checkpoints

1. **Health:** <http://127.0.0.1:8180/api/health> returns `{"status":"ok"}`.
2. **UI:** <http://127.0.0.1:8180/> shows the hodeco shell and top tabs.
3. **Log:** operational log reports the listening address.
4. **Service:** add the controller in **Networks > Services**, or edit `services.yaml` next to `config.yaml`:

   ```yaml
   services:
     - alias: ZW
       protocol: zwave
       transport: serial
       entry: /dev/ttyUSB0   # COM4 on Windows
       params:
         baudRate: 115200
     - alias: ZB
       protocol: zigbee
       transport: serial
       entry: /dev/ttyUSB1   # COM5 on Windows
       params:
         baudRate: 57600
         flowControl: none
   ```

   UI saves apply immediately. Direct file edits require restart; there is no file watcher.

   Baud rates are common defaults, not universal; check the controller manual. HUSBZB-1 ZigBee works with `flowControl: none` at 57600 8N1; use `software` if the stick/firmware requires XON/XOFF.

5. **Messages:** open **Messages**. With a connected controller frames appear. ZigBee coordinator messages decode as EZSP; ASH ACKs/NAKs appear as raw link messages; responses/callbacks include nested ZCL fields where applicable.

If the service stays disconnected, check port name, permissions, and log; see [troubleshooting](#if-something-does-not-work).

## Path 2: install a Linux package

```sh
sudo apt install ./hodeco_<version>_amd64.deb
# or
sudo dnf install ./hodeco-<version>-1.x86_64.rpm
```

The package:

- creates/repairs the `hodeco` system user/group and adds it to `dialout`, `uucp`, `plugdev` when present;
- prepares `/etc/hodeco`, `/var/log/hodeco`, and `/var/lib/hodeco/{messages,tasks,states,things}`;
- enables and starts `hodeco.service` on fresh install;
- on upgrade stops the running service, replaces files, and restarts it only if it was running.

```sh
sudo systemctl status hodeco
sudo systemctl restart hodeco
```

`/etc/hodeco/config.yaml` is a package config file; local edits survive upgrades. Device labels live in `things.yaml`. Uninstalling stops/disables the unit but keeps the `hodeco` user and data directories for reinstall.

Layout and downloads: [Releases](Releases).

## Path 3: build from source

Prerequisites:

- Rust 1.95 or newer with 2024 edition.
- Windows: Visual Studio C++ build tools and Windows SDK (`mc.exe` and `rc.exe` for the Event Log message table).
- Linux: no C toolchain required for the default build.

```sh
cargo build --workspace
cargo test --workspace
cargo run -- run
```

Cross-checks:

```sh
cargo check --target x86_64-unknown-linux-gnu --all-targets
cargo check -p hodeco-contract --target wasm32-unknown-unknown
```

### Build the web UI

The UI is a separate workspace under `hodeco-ui/`. Build needs `wasm32-unknown-unknown`, `wasm-bindgen-cli` matching `hodeco-ui/Cargo.lock`, and on Linux/macOS the `gzip` CLI (PowerShell uses .NET compression):

```sh
rustup target add wasm32-unknown-unknown
cargo install wasm-bindgen-cli --version 0.2.130
```

Run from `hodeco-ui`:

```powershell
.\scripts\build-web.ps1
```

```sh
./scripts/build-web.sh
```

Output goes to `hodeco-ui/dist`: raw assets plus gzip sidecars and Brotli sidecars when a Brotli tool is available. Point `httpServer.static.dir` there. Precompressed serving is enabled by default; clients without Brotli/gzip get raw files.

The browser connects to page directory + `/api/ws`, for example `ws(s)://host/hodeco/api/ws` for a UI at `/hodeco/`. Use `?gateway_url=` for a remote gateway or different reverse-proxy prefix. Details: [hodeco-ui README](../blob/HEAD/hodeco-ui/README.md).

## Install as a service

### Linux packages

Use Path 2 unless you need a portable archive.

### Portable archive

```sh
sudo hodeco install [--config /path/to/config.yaml] [--user hodeco]
sudo hodeco start
sudo hodeco status
sudo hodeco restart
sudo hodeco stop
sudo hodeco uninstall
```

### Windows

From an elevated prompt:

```text
hodeco install
hodeco start
hodeco status
hodeco restart
hodeco stop
hodeco uninstall
```

The Windows service runs as `LocalSystem`. Explicit `--config` is converted to an absolute path at install.

### Service details

- For manual installs, `--user` defaults to `SUDO_USER`, then `USER`, then `root`. The account must exist. A warning prints if it is not in `dialout`, `uucp`, or `plugdev`.
- Package-installed units are left alone by `hodeco install`/`uninstall`; manage them with the package manager.
- The unit uses `LogsDirectory=hodeco` and `StateDirectory=hodeco`, creating `/var/log/hodeco` and `/var/lib/hodeco` for the service user.
- Manual installer warns when the service account cannot write `/etc/hodeco/config.yaml`; use `--config` with a writable path or fix permissions. Packages prepare `/etc/hodeco` for write-back.

## If something does not work

Start with the operational log; it reports port open errors, bind address, and rejected config files.

| Symptom | Likely cause | Try |
| --- | --- | --- |
| `Port already in use` | Another process uses HTTP port. | Change `httpServer.port`. |
| UI blank or 404 | Wrong static dir or missing `index.html`. | Point `httpServer.static.dir` at `site/` or `hodeco-ui/dist`; check `index.html`. |
| `Permission denied` on serial port | Service account lacks serial group. | Add user to `dialout`/`uucp`/`plugdev`, sign out/in. Packages handle `hodeco` user. |
| Service stays disconnected | Wrong port, baud, flow control, or controller unplugged. | Check entry/params and log open error. Try by-id path. |
| Config changes do not persist | Service user cannot write config/catalog. | Use writable `--config` path or adjust permissions; packages make `/etc/hodeco` group-writable. |
| Windows service commands fail | Not elevated. | Run prompt as Administrator. |
| Linux release has no UI | Portable archive started without its config, so defaults point at `/var/lib/hodeco` and `/usr/share/hodeco/site`. | Run from extracted folder with `--config config.yaml`. |
| Frames do not appear | Controller idle or wrong protocol/baud. | Check **Networks > Services** state; check log for decode/timeout errors. |

## Related pages

- [Configuration](Configuration) — config, catalogs, service params.
- [Web UI](Web-UI) — first-run screens.
- [HTTP API](HTTP-API) — first request and method index.
- [WebSocket](WebSocket) — live events.
- [Logging](Logging) — log files and rotation.
- [Tasks](Tasks) and [Schedules](Schedules) — automation.
- [Releases](Releases) — archives, packages, targets.
