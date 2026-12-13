# Contributing

Thanks for helping people look after their drives.

## Reporting a bug

Open an issue and include:

- Windows version
- Drive model and how it is connected (NVMe, SATA, USB, RAID)
- What you expected and what you saw
- A screenshot or the relevant lines of `%LOCALAPPDATA%\HardDiskWatcher\service.log`

Remove drive serial numbers and anything else private before posting.

## Making a change

1. For anything large, open an issue first so we can agree on the approach.
2. Fork the repository and create a branch.
3. Keep each pull request to one change.
4. Run the checks below. CI runs the same ones.

```powershell
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test
```

**Stop a running collector before testing** (`harddisk-watcher-service.exe --stop`). The IPC test needs the single-instance lock and fails while the service holds it. A running service also locks its `.exe`, so `cargo build --release` cannot replace it.

## Project layout

| Path | Contents |
| --- | --- |
| `src/collector/` | Windows queries: drives, NVMe, SATA SMART, processes |
| `src/storage/` | SQLite schema, queries and wear forecast |
| `src/monitor/` | Data the UI reads, and control of the service |
| `src/ui/` | egui screens |
| `src/bin/` | The `service` and `ui` executables |
| `tests/` | Parser, storage and IPC tests |

## Guidelines

- Read drives, never write to them. Do not add commands that change drive state.
- Keep the collector light. Extra writes to the SSD defeat the purpose.
- Keep data local. Anything that sends data off the machine needs discussion first.
- Explain why each new `unsafe` block is sound with a `// SAFETY:` comment.
- When adding support for a vendor's SMART attributes, include a parser test with sample bytes.
