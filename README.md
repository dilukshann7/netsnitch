# NetSnitch

See which apps on your PC use the network, how much, over which network or VPN,
and which addresses they talk to. Set speed limits or block an app.

Windows 10/11, x64. Written in Rust; the window is drawn on the GPU with egui.

## Install it

Download `NetSnitch-Setup` from the
[latest release](https://github.com/dilukshann7/netsnitch/releases/latest) and
run it. It needs administrator rights once, to install the service that records
usage in the background, whether or not the window is open. Running a newer
setup updates NetSnitch and keeps your history.

The setup is not code-signed, so Windows may say that it comes from an unknown
publisher: choose **More info**, then **Run anyway**. Each release lists the
SHA-256 of its files.

To remove it, use **Installed apps** in Windows' settings. It asks whether to
keep what was recorded.

There is also a zip without a setup: unpack it, open `netsnitch.exe` and press
**Start recording**.

## Build it

With [Rust](https://rustup.rs) and the Visual Studio C++ build tools:

```powershell
.\package.ps1
```

This fills `dist`. The installer is included if
[Inno Setup 6](https://jrsoftware.org/isinfo.php) is there.
`netsnitch.exe --demo` shows the window with made-up data, and
`netsnitch.exe --tray --demo` the icon next to the clock.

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

## Next to the clock

An icon there keeps an eye on things while the window is closed. Point at it for
the current speed and today's usage, or click it to open NetSnitch. It is a small
process of its own that starts when you sign in, and it sends a notification when

- an app goes online for the first time,
- an app uses unusually much: at least 500 MB within an hour, and five times what
  a busy hour is for it,
- a data allowance is nearly or completely used up,
- a VPN or proxy disconnects,
- recording, blocking or limiting stops working.

While something fills the whole screen, they wait. The icon's menu pauses them
for an hour. The gear in the window switches each kind, or
the whole icon, off, and an app's details have a switch for unusual usage of
just that app. In the zip without a setup the icon starts out switched off.

## Analytics

Pick any timeframe, or drag across the chart to zoom in, and see what used data
by app, website, address, network, port or single connection. Clicking an entry
narrows everything else to it. Websites are host names reduced to the part that
someone registered, so `cdn.example.com` counts towards `example.com`.

## Rules

A rule covers everything on the PC, an app group, or one app, either on any
network or on a certain one. It can limit speed, block, or allow, all the time
or at certain times.

- **Blocks:** the most precise rule decides. With everything blocked, an app
  that is allowed still works. Blocking an app cuts off all of its traffic.
  Blocking a network or everything cuts off the internet and leaves the local
  network and programs talking to each other on this PC alone. Connections that
  are already open are cut too.
- **Limits** add up: traffic keeps to every limit that covers it. A limit is
  shared by all it covers.
- **App groups** let one rule cover several apps. A rule for an app beats one
  for its group, and a rule for a group beats one for a network or the whole PC.
  If an app is in two groups that disagree, it is blocked.
- **Schedules** have days and a time window, which may run past midnight. While
  one applies, it takes over from the rule for all the time: 1 MB/s normally and
  5 MB/s at night, or everything blocked except from 17:00 to 21:00.
- **Blocked addresses and ports** apply to every app, whatever its rules. A
  website cannot be blocked by name, only its addresses, and those are often
  shared with other sites.
- **VPN or proxy only** lets internet traffic out through a VPN adapter or a
  VPN or proxy program, whether known or marked as one, and nothing else.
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
two programs, or three when a VPN hands its traffic to a local proxy. NetSnitch
records every hop but counts the bytes once: the total is what left through the
real network adapter, apps keep the bytes they used, and the VPN or proxy is
left with only its own overhead.

A VPN or proxy is recognised by its program name or because Windows' proxy
setting points at it. An unrecognised one shows up as an app that uses a lot of
data, and Analytics counts what a VPN carries twice. The total on the Overview
page and data allowances are still right.

If that happens, open the program on the Apps page and answer **VPN or proxy**
with *Yes*. *No* is for one that was recognised by mistake. This also corrects
earlier traffic, except what apps sent through a local proxy: that was recorded
as traffic within the PC, and counts for the apps only from then on.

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
