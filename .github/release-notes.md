**Find out which app is writing to your SSD the most.** Windows 10/11, 64-bit. Nothing to install.

### How to use

1. Download the `.zip` below and extract it to a folder you will keep, such as `C:\Tools\HardDiskWatcher`.
2. Run `harddisk-watcher-ui.exe`.
3. Click **Start service**. Tick **Start with Windows** to keep collecting after a reboot.

Keep both `.exe` files together.

**Windows may warn you.** The files are not code-signed, so SmartScreen can show "Windows protected your PC". Click **More info → Run anyway** if you trust this download. These files were built by GitHub Actions from the tagged source, and you can check the zip against the `.sha256` file:

```powershell
Get-FileHash .\harddisk-watcher-*-windows-x64.zip -Algorithm SHA256
```

**Before removing it:** untick **Start with Windows**, click **Stop service**, then delete the folder. Collected data is in `%LOCALAPPDATA%\HardDiskWatcher\`.

Per-app figures count what each app asked Windows to read or write, which can differ from what physically reached the drive. See the README.
