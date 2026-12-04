# wallit

A wallpaper for Wayland that changes with your workspace. Each workspace shows its own picture, and when you switch, the wall slides sideways to the next one. The pictures can be separate files or one long panorama.

It is a small Rust program. It follows workspaces through the standard `ext-workspace-v1` protocol, or through the IPC of Mango, Hyprland, Sway and niri. When nothing moves it uses no CPU.

## Requirements

* A Wayland compositor with layer shell (`zwlr_layer_shell_v1`). Mango, Hyprland, Sway, niri, river, labwc and most wlroots compositors have it. GNOME and X11 window managers do not.
* To build: Rust 1.77 or newer. No C libraries.

## Install

```sh
git clone <repo url> wallit
cd wallit
cargo build --release
install -Dm755 target/release/wallit ~/.local/bin/wallit
```

## Quick start

Put numbered pictures in a folder, `slice_01.png` to `slice_10.png`. The number is the workspace, and 10 is the one on the 0 key. Then run:

```sh
wallit --dir ~/wallpapers
```

Or give it one long picture and the number of workspaces:

```sh
wallit --image ~/wallpapers/long.png --slices 10
```

Add it to your compositor's autostart (see below) and stop any other wallpaper program (swaybg, hyprpaper, awww) so they do not fight.

Running `wallit` again replaces the copy that is already running.

## Pictures

| Source | How |
|---|---|
| Folder | `--dir FOLDER`. The number at the end of each file name is the workspace |
| List | `[windows]` in the config file. Any file names, any folders |
| Panorama | `--image FILE --slices N`. Cut into N equal slices after fitting, so the joins have no seam |

Use a picture size equal to your biggest monitor, for example 2880x1620 per slice. A panorama for 10 workspaces on a 16:9 screen should be 10 times as wide as one screen. PNG and JPEG are read.

## Config

The config is `~/.config/wallit/config.toml`. Write a commented example with `wallit --init-config`, then check it with `wallit --check`.

```toml
[windows]
one = ~/wallpapers/a.png
two = ~/wallpapers/b.png
# ...
zero = ~/wallpapers/j.png     # zero is workspace 10, the 0 key
default = ~/wallpapers/plain.png

[motion]
slide_speed = normal          # fast, normal, slow, instant, or seconds like 0.2

[monitors]
default = on, cover
HDMI-A-1 = off

[general]
backend = auto
```

Flags beat the file and the file beats the defaults. Paths can be absolute, start with `~`, or be relative to the config file. A bad line is reported with its line number and ignored.

| Setting | Flag | Default | Meaning |
|---|---|---|---|
| `[windows]` `one`..`zero`, `11`.. | | | Picture of a workspace. Numbers and words both work, up to 100 |
| `[windows] default` | `--default FILE` | none | Picture for workspaces without one |
| `[windows] missing` | | `default` | `default` or `previous` (nearest earlier picture) |
| `[windows] count` | `-n N` | highest set | Number of workspaces on the wall |
| `[folder] dir` | `-d FOLDER` | none | Folder of numbered pictures |
| `[panorama] file`, `slices` | `-i FILE`, `--slices N` | none, 10 | One long picture and how many slices |
| `[motion] slide_speed` | `-s S` | `normal` | Time of a one step slide. `fast` 0.10 s, `normal` 0.16 s, `slow` 0.26 s |
| `[motion] slide_max` | | 0.30 s | Longest slide for far jumps |
| `[motion] easing` | `--easing E` | `smooth` | `smooth`, `linear`, `ease-out` |
| `[behavior] beyond` | `--beyond M` | `clamp` | Workspace past the last slice: `clamp` or `wrap` |
| `[monitors] default`, `NAME` | `--fit M`, `-o A,B` | `on, cover` | Per monitor: `on` or `off`, `cover` or `fill` |
| `[general] backend` | `-b B` | `auto` | `auto`, `ext`, `mango`, `hyprland`, `sway`, `niri`, `none` |
| `[general] cache` | `--cache-dir D` | `~/.cache/wallit` | Where resized walls are kept |
| `[general] stop` | `--stop A,B` | none | Other wallpaper programs to stop |
| `[general] replace` | `--no-replace` | `yes` | Replace a running copy |

`cover` scales the picture to fill the screen and crops the edges. `fill` stretches it to the exact screen size. This is different from swaybg, where `fill` means `cover`.

Other flags: `--check`, `--print-config`, `--init-config`, `--list-workspaces`, `--build-cache`, `--debug` (or `WALLIT_DEBUG=1`), `--config FILE`, `--no-config`, `--help`, `--version`.

## Autostart

Use the full path if `wallit` is not in your PATH.

```
# Mango (config.conf)
exec-once=wallit

# Hyprland (hyprland.conf)
exec-once = wallit

# Sway (config). Remove any "output * bg" line first.
exec wallit

# niri (config.kdl)
spawn-at-startup "wallit"

# river (init)
riverctl spawn wallit

# labwc (autostart)
wallit >/dev/null 2>&1 &
```

The Mango and Sway lines were tested. The others follow each compositor's documentation.

## Compositors

Tested in December 2026 on one machine. Nested means the compositor ran inside a window with a throwaway config.

| Compositor | Version | Tested with | Result |
|---|---|---|---|
| Mango | 0.16.0 | live, two monitors, ext and `mmsg` | works |
| Sway | 1.12 | nested, ext and Sway IPC, monitor added and removed | works |
| Hyprland | 0.57.2 | nested, ext and Hyprland socket | works |
| niri | 26.04 | nested, ext and niri socket | works |
| river, labwc | | not installed here | untested |
| GNOME, i3 | | | cannot work, no layer shell |

With `backend = auto` it uses `ext-workspace-v1` when the compositor offers it, otherwise the IPC it finds in the environment. `wallit --list-workspaces` shows what each source reports.

## Hardware use

Measured on an Intel i9-13900H, the laptop panel at 2880x1620 120 Hz on the Intel GPU, and a 1920x1080 60 Hz monitor on an NVIDIA RTX 3050, under Mango, with 10 slices.

| | Measured |
|---|---|
| CPU idle | 0 |
| CPU sliding | about 2.4 ms per frame, roughly 25 to 30 percent of one core while a slide runs |
| GPU | none, it writes shared memory buffers |
| Frame rate | one frame per compositor frame callback, 120 fps alone on the laptop panel. Both monitors sliding together: 60 to 90 fps laptop, 35 to 60 fps HDMI. The limit there is the compositor |
| RAM | about 400 MB counted as resident: 267 MB is the mapped cache (file pages the kernel can drop), 52 MB frame buffers shared with the compositor, 82 MB private |
| Disk | cache of 187 MB for 2880x1620 and 83 MB for 1920x1080 |
| Startup | 15 ms with a cache, 0.3 to 0.4 s per monitor to build it |

For other setups, with W x H the monitor size in pixels and N the number of slices:

* cache on disk and mapped RAM per monitor size: `N * W * H * 4` bytes
* frame buffers per monitor: up to `3 * W * H * 4` bytes
* CPU per frame: one memory copy of `W * H * 4` bytes

Clear the cache with `rm -rf ~/.cache/wallit`. It is rebuilt at the next start.

## Troubleshooting

* **Only windows, no wall.** Windows cover it. Look at an empty workspace.
* **No slide on one monitor.** If windows cover that monitor, the compositor pauses its frames and the slide finishes unseen. If not, run `wallit --list-workspaces` and check the monitor shows the right workspace. Try another `--backend`.
* **Black screen or another wallpaper.** Another wallpaper program is still running. Stop it or list it under `stop`.
* **Dark grey screen.** No picture could be read for that workspace. `wallit --check` names the missing file.
* **Wrong workspace followed.** Force a backend with `--backend`.
* **Old picture after editing a file.** `rm -rf ~/.cache/wallit`.
* **"no layer shell".** The compositor cannot host a wallpaper client.

## Update and uninstall

Update: `git pull`, `cargo build --release`, install the binary again, run `wallit`. It replaces the old copy.

Uninstall: `pkill -x wallit`, remove the binary, `~/.cache/wallit`, `~/.config/wallit` and the autostart line.
