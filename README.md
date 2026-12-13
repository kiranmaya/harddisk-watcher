# HardDisk Watcher

**Find out which app is writing to your SSD the most.**

SSD and NVMe prices are through the roof. Right now these drives might as well be gold, and every one of them has a limited number of writes in it. It's time we protected them.

HardDisk Watcher is a small Windows tool, written in Rust, that records disk activity every minute and shows you who is wearing out your drive.

![Overview: drive health, wear, temperature and top disk-writing processes](docs/screenshots/overview.png)

In the screenshot above, about 40 minutes of normal use on a real PC, `chrome.exe` had written 6.33 GB. The next app had written 84 MB.

## What you get

- **Top writers:** every running process ranked by how much it writes, with a history chart per app
- **Drive health:** health and wear percentage, temperature, spare capacity, lifetime host reads and writes
- **SMART details:** the NVMe health log and SATA SMART attributes
- **Life estimate:** a rough projection of remaining drive life at your current write rate
- **History:** minute-by-minute snapshots you can browse and export to CSV
- **Runs quietly:** a background collector, optionally started with Windows, separate from the UI
- **Stays on your PC:** data is stored in a local SQLite file, and the app has no networking code

### Which app is writing?

![Processes tab with a per-app read and write history](docs/screenshots/processes.png)

### SMART and NVMe health

![SMART tab showing NVMe health log attributes](docs/screenshots/smart.png)

### History

![History tab with minute-by-minute snapshots](docs/screenshots/history.png)

## Download

**[Get the latest release](https://github.com/kiranmaya/harddisk-watcher/releases/latest)** for Windows 10 or 11 (64-bit). Extract the zip to a folder you will keep, run `harddisk-watcher-ui.exe` and click **Start service**. The files are not code-signed, so Windows SmartScreen may warn you.

## Build from source

You need Windows 10 or 11 (64-bit) and a current stable [Rust toolchain](https://rustup.rs).

```powershell
git clone https://github.com/kiranmaya/harddisk-watcher.git
cd harddisk-watcher
cargo build --release
.\target\release\harddisk-watcher-ui.exe
```

Click **Start service** to begin collecting. Tick **Start with Windows** to keep collecting after a reboot. The longer it runs, the more useful the numbers are.

Keep both `.exe` files in the same folder, because the UI launches the collector from there.

### Command line

```powershell
.\harddisk-watcher-service.exe --status      # is it running, how much is stored
.\harddisk-watcher-service.exe --once        # take one snapshot and exit
.\harddisk-watcher-service.exe --stop        # stop the background collector
.\harddisk-watcher-service.exe --export-csv report.csv
.\harddisk-watcher-service.exe --help        # everything else
```

Data lives in `%LOCALAPPDATA%\HardDiskWatcher\`.

## Read the numbers correctly

- **Per-app figures are what the app asked Windows to read or write**, not what physically reached the flash. Caching, and I/O that never touches a disk, can make them higher than the drive's own counters. Use them to compare apps and spot the heavy ones.
- **Per-app figures are not split by drive.** The drive cards show per-drive totals.
- **Writes made by Windows on an app's behalf** (paging, cache flushing) can show up under `System`.
- **The life estimate is an extrapolation** from the drive's wear percentage and your recent write rate. It is not a failure prediction. Keep backups.
- **SMART support varies.** USB enclosures and RAID controllers often hide health data, and SATA vendors disagree on what their attributes mean.

## What the watcher itself costs

A monitor that protects your SSD should say what it writes. On the test PC (about 280 processes, 1-minute interval) the collector wrote roughly 340 MB a day, and the database grew about 36 KB per snapshot, which is around 1.5 GB at the default 30-day retention. To reduce it, set **Sample every** to 5m in the UI.

## Privacy

The local database holds the names of the programs you run and your drive serial numbers. Check any database, CSV export or screenshot before you share it.

## Contributing

Bug reports from different drives are especially useful. See [CONTRIBUTING.md](CONTRIBUTING.md), [CODE_OF_CONDUCT.md](CODE_OF_CONDUCT.md) and [SECURITY.md](SECURITY.md).

## License

[MIT](LICENSE)
