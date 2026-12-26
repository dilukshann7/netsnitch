# NetSnitch

See which apps on your PC use the network, how much, over which network or VPN,
and which addresses they talk to. Set speed limits or block an app.

Windows 10/11, x64. Written in Rust; the window is drawn on the GPU with egui.

## Run it

```powershell
.\package.ps1
.\dist\NetSnitch\netsnitch.exe
```

On first start, press the button to install the recorder. Windows asks for
admin rights once. From then on it records in the background, whether or not
the window is open. `netsnitch.exe --demo` shows the window with made-up data.

## How it works

| Part | Job |
| --- | --- |
| `crates/app` | The window. Runs without admin rights. |
| `crates/collector` | `netsnitch-service.exe`, a Windows service that counts, stores and limits. |
| `crates/protocol` | Messages between the two, over a named pipe. |
| `vendor/windivert` | The WinDivert 2.2.2 driver, unmodified, used for speed limits. |

- **Counting** uses Windows' own event tracing. No driver is involved.
- **Speed limits** load the WinDivert driver, only while a limit is set. Limits
  apply to internet traffic, not to your local network. Some antivirus and
  anti-cheat software objects to WinDivert; recording keeps working without it.
  Downloads and UDP are limited by holding packets back. TCP uploads are limited
  by pacing the acknowledgements that come back, because Windows sends uploads
  in blocks that WinDivert does not see.
- **Blocking** uses the Windows Filtering Platform. No driver is involved.

## Analytics

Pick any timeframe, or drag across the chart to zoom in, and see what used data
by app, website, address, network, port or single connection. Clicking an entry
narrows everything else to it. Websites are host names reduced to the part that
someone registered, so `cdn.example.com` counts towards `example.com`.

## Rules

A rule covers everything on the PC, one network, one app, or one app on one
network. It can limit speed, block, or allow.

- **Blocks:** the most precise rule decides. With everything blocked, an app
  that is allowed still works. Blocking an app cuts off all of its traffic.
  Blocking a network or everything cuts off the internet and leaves the local
  network and programs talking to each other on this PC alone. Connections that
  are already open are cut too.
- **Limits** add up: traffic keeps to every limit that covers it. A limit is
  shared by all it covers.
- **Blocked addresses and ports** apply to every app, whatever its rules. A
  website cannot be blocked by name, only its addresses, and those are often
  shared with other sites.
- **VPN or proxy only** lets internet traffic out through a VPN adapter or a
  known VPN or proxy program, and nothing else.
- **Data allowances** count what a network or the whole PC uses per day, week or
  month. Once used up they warn, slow down or block until the next period. The
  check runs once a second, so a fast download can go slightly over.

**Not covered:** traffic from inside WSL 2 and Hyper-V machines. Blocks,
VPN-only and speed limits do not reach it: none of the filters tried stopped
WSL reliably without cutting off Windows too. To take WSL offline as well, shut
it down with `wsl --shutdown`.

Blocks are in force while the service runs. Windows starts it at boot, so there
is a short moment before that without them.

## VPNs and proxies

With a VPN or a local proxy such as v2ray running, the same bytes pass through
two programs. NetSnitch records both hops but counts them once: the total is
what left through the real network adapter, apps keep the bytes they used, and
the VPN or proxy is left with only its own overhead.

A proxy is recognised by its program name or because Windows' proxy setting
points at it. An unrecognised one shows up as an app that uses a lot of data;
the total is still right.

## Your data

- Usage is stored in `C:\ProgramData\NetSnitch\netsnitch.db`, readable only by
  administrators. Only the Windows user who installed the service can open it
  through the window.
- Totals per app and network are kept for good, in 15-minute steps. Addresses,
  ports and single connections are kept for 90 days: by the minute for the last
  two days, in 15-minute steps before that.
- Nothing is uploaded. To name addresses, the service asks your PC's normal DNS
  server for the reverse name of addresses your PC connected to.

## Known limits

- Counts cover what apps send and receive, without packet headers, so they come
  out about 2% below the network adapter's own counter.
- Large uploads can appear as a spike, because Windows reports them when the
  app hands the data over.
- Traffic from inside WSL 2 and Hyper-V machines does not belong to a Windows
  app and is not counted.

## License

NetSnitch is under the [MIT License](LICENSE). Two bundled parts have their own:

- [WinDivert](https://github.com/basil00/WinDivert) 2.2.2, in `vendor/windivert`:
  LGPL version 3 or GPL version 2, see [its license](vendor/windivert/LICENSE).
- [Inter Tight](https://github.com/rsms/inter-tight), in `crates/app/assets/fonts`:
  SIL Open Font License, see [its license](crates/app/assets/fonts/OFL.txt).
