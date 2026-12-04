# pano_wall

One long wallpaper across your workspaces. Each workspace shows its own part of the picture, and when you switch workspace the wall slides sideways to the new part, smoothly, at the refresh rate of the monitor. When nothing moves it uses no CPU at all.

It is a small native Wayland client written in Rust. It draws a background layer surface on every monitor and follows workspaces through the standard ext-workspace protocol or through the IPC of Mango, Hyprland, Sway or niri.

## Contents

1. [What you need](#what-you-need)
2. [Install](#install)
3. [Prepare the pictures](#prepare-the-pictures)
4. [First run](#first-run)
5. [Autostart per compositor](#autostart-per-compositor)
6. [Check that it works](#check-that-it-works)
7. [Configuration](#configuration)
8. [How workspaces are followed](#how-workspaces-are-followed)
9. [Which compositors were tested](#which-compositors-were-tested)
10. [Hardware use](#hardware-use)
11. [Limits](#limits)
12. [Troubleshooting](#troubleshooting)
13. [Update and uninstall](#update-and-uninstall)
14. [FAQ](#faq)
15. [License](#license)

## What you need

To build:

* Rust and cargo 1.77 or newer (built and tested with 1.99). No C libraries are needed, the Wayland code is pure Rust.

To run:

* A Wayland compositor with the layer shell protocol (`zwlr_layer_shell_v1`) and `wl_shm`. Mango, Hyprland, Sway, niri, river, labwc, Wayfire and most wlroots based compositors have it. GNOME does not.
* `wp_viewporter` is used when present for sharp pictures on scaled monitors. Without it the wall is drawn at logical size times the integer scale.
* For the Mango IPC backend only: `mmsg` in your PATH. The other backends need nothing extra.

## Install

```sh
cd pano_wall        # the project folder
cargo build --release
```

The binary is `target/release/pano_wall`. Copy it somewhere in your PATH:

```sh
install -Dm755 target/release/pano_wall ~/.local/bin/pano_wall
```

Run the tests if you like (they need no display):

```sh
cargo test --release
```

## Prepare the pictures

There are three ways to give it pictures. Pick one.

### A. A folder of numbered pictures

```
~/wallpapers/pano/slice_01.png
~/wallpapers/pano/slice_02.png
...
~/wallpapers/pano/slice_10.png
```

The number at the end of the file name is the workspace. `slice_10.png` and `slice_00.png` both mean workspace 10, the one on the 0 key. PNG and JPEG work. Any name works as long as it ends in the number, `3.jpg` or `wall-07.png` are fine.

```sh
pano_wall --dir ~/wallpapers/pano
```

### B. One picture per workspace in the config file

List them in `[windows]` of the config file (see [Configuration](#configuration)). This is the same as the folder, but the files can have any name and live anywhere.

### C. One long panorama

```sh
pano_wall --image ~/wallpapers/long.png --slices 10
```

pano_wall fits the whole picture to the size of the full wall first and cuts it afterwards, so the slices join without a seam.

### Picture sizes

* Each slice is best at the pixel size of your largest monitor, for example 2880x1620 or 3840x2160. Smaller pictures are scaled up and look soft.
* A panorama for 10 workspaces on a 16:9 monitor is best at 10 times the width, for example 19200x1080 or 28800x1620. With another shape the `cover` fit crops the ends (top and bottom stay whole), the `fill` fit stretches it.
* Monitors with different sizes are fine. Each monitor gets its own resized copy of the wall.

### Making a seamless panorama

The wall only looks continuous if the picture is continuous across the slice borders. Some ways to get one:

* Paint or render one wide picture at the full size (for example 28800x1620) and let pano_wall cut it, or cut it yourself:

  ```sh
  magick long.png -crop 10x1@ +repage -scene 1 slice_%02d.png
  ```

* Stitch real photos into a panorama with Hugin, then crop to the wanted ratio.
* Render the scene in a 3D or generative tool in global coordinates, so that slice N ends exactly where slice N+1 starts.

Check the seams by switching between neighbouring workspaces. During a slide you see the join of the two slices.

## First run

```sh
pano_wall --dir ~/wallpapers/pano
```

The first start on a monitor size builds the cache (about 0.3 s per monitor for 10 slices at 2880x1620). After that a start takes a few milliseconds. It prints one line about which backend it uses, for example:

```
pano_wall: following workspaces with: ext
```

Switch workspaces and watch the wall slide. To save your choices, write a config file:

```sh
pano_wall --init-config          # writes ~/.config/pano_wall/config.toml
$EDITOR ~/.config/pano_wall/config.toml
pano_wall --check                # shows what it resolved and any problems
pano_wall                        # runs with the config
```

Running `pano_wall` again stops the copy that is already running on the same display and takes its place. This makes it safe to put in an autostart that runs on every config reload.

Stop any other wallpaper program (swaybg, hyprpaper, swww, awww) or list it under `stop` in `[general]` so pano_wall stops it once the wall is on screen. Both draw on the background layer and the one on top wins.

## Autostart per compositor

Replace `pano_wall` by the full path if it is not in your PATH. Add flags like `--dir ...` if you do not use a config file. The Mango and Sway lines were used in the tests, the others follow the documentation of each compositor.

**Mango** (`~/.config/mango/config.conf`):

```
exec-once=pano_wall
```

**Hyprland** with a `hyprland.conf` (older versions):

```
exec-once = pano_wall
```

**Hyprland** with the Lua config (0.57 uses it, this snippet follows the example inside Hyprland and is untested):

```lua
hl.on("hyprland.start", function ()
  hl.exec_cmd("pano_wall")
end)
```

**Sway** (`~/.config/sway/config`). Remove any `output * bg ...` line, it starts swaybg.

```
exec pano_wall
```

**niri** (`~/.config/niri/config.kdl`, this line is untested, pano_wall itself was tested in niri):

```
spawn-at-startup "pano_wall"
```

**river** (the `init` script, untested):

```sh
riverctl spawn pano_wall
```

**labwc** (`~/.config/labwc/autostart`, untested):

```sh
pano_wall >/dev/null 2>&1 &
```

## Check that it works

* `pano_wall --check` prints the resolved settings and every problem with the file name and line number.
* `pano_wall --list-workspaces` prints the outputs, the ext-workspace data of the compositor, which compositor IPC it found, and for 1.5 seconds what that backend reports. If a monitor shows the right workspace here, the wall will follow it.
* `pano_wall --debug` (or `PANO_DEBUG=1 pano_wall`) logs every workspace change and every slide with its frame count and frame gaps:

  ```
  eDP-1: workspace 3
  eDP-1 slide to slice 3 from x 0, 2.00 slices, 0.185 s
  eDP-1 done: 22 frames in 0.188 s, mean gap 8.32 ms, max gap 9 ms
  ```

## Configuration

### Where and in which order

* The file is `~/.config/pano_wall/config.toml` (or `$XDG_CONFIG_HOME/pano_wall/config.toml`). Use `--config FILE` for another one, `--no-config` to ignore it.
* Flags win over the file, the file wins over the built in defaults.
* The file is plain sections with `key = value` lines. Quotes around values are optional, `#` starts a comment.
* Paths can be absolute, start with `~`, or be relative to the folder of the config file.
* A wrong value is reported with its line and key, and the default is used. An unknown key or section is reported and ignored. Neither stops the wall.
* A workspace without a picture never crashes anything. It shows the `default` picture, or the nearest earlier picture with `missing = previous`, or plain dark grey if there is nothing at all.

### Workspace keys

In `[windows]` the keys are workspace numbers, written as words or digits:

| Key | Workspace |
|---|---|
| `one` ... `nine` or `1` ... `9` | 1 to 9 |
| `zero`, `ten`, `0` or `10` | 10, the one on the 0 key (Mod+0) |
| `eleven` ... `twenty` or `11`, `12`, `13` ... | 11 and up, to 100 |

### Every setting

| Config file | Flag | Default | What it does |
|---|---|---|---|
| `[windows]` `one` ... `zero`, `11` ... | | none | Picture of that workspace |
| `[windows] default` | `--default FILE` (also `--fallback`) | none | Picture for workspaces without one |
| `[windows] missing` | | `default` | `default` shows the default picture, `previous` the nearest earlier one |
| `[windows] count` | `-n`, `--count N` | highest picture number, or `slices` | How many workspaces the wall spans |
| `[folder] dir` | `-d`, `--dir FOLDER` | none | Folder of numbered pictures. `[windows]` lines win over files with the same number |
| `[panorama] file` | `-i`, `--image FILE` | none | One long picture, cut into slices. Wins over `[windows]` and `[folder]` |
| `[panorama] slices` | `--slices N` | 10 | Number of slices of the panorama |
| `[motion] slide_speed` | `-s`, `--speed S` | `normal` | One step slide: `fast` (0.10 s), `normal` (0.16 s), `slow` (0.26 s), `instant`, or seconds like `0.2`, `0.2s`, `200ms` |
| `[motion] slide_max` | | 0.30 s at `normal`, scales with the speed | Longest slide for far jumps |
| `[motion] easing` | `--easing E` | `smooth` | `smooth` (eased in and out, keeps its speed if you switch again mid slide), `linear`, `ease-out` |
| `[behavior] beyond` | `--beyond MODE` | `clamp` | Workspaces past the last slice: `clamp` stays on the last slice, `wrap` starts again at the first |
| `[monitors] default` | `--fit MODE` | `on, cover` | Words for all monitors: `on` or `off`, `cover` or `fill` |
| `[monitors] NAME` | `-o`, `--outputs A,B` | as default | Same words for one monitor, by output name (`eDP-1 = on, fill`, `HDMI-A-1 = off`). `--outputs` turns on only the listed ones |
| `[general] backend` | `-b`, `--backend B` | `auto` | `auto`, `ext`, `mango`, `hyprland`, `sway`, `niri`, `none` |
| `[general] cache` | `--cache-dir DIR` | `~/.cache/pano_wall` | Where the resized walls are kept |
| `[general] stop` | `--stop A,B` | none | Programs to stop once the wall is on screen, by process name |
| `[general] replace` | `--no-replace` | `yes` | Stop a running copy on the same display when starting |
| | `-c`, `--config FILE` | `~/.config/pano_wall/config.toml` | Config file to read |
| | `--no-config` | | Ignore the config file |
| | `--debug` | off | Log workspace changes and slide timing (also `PANO_DEBUG=1`) |
| | `--check` | | Print the resolved settings and problems, then quit |
| | `--print-config` | | Print the commented example config with all defaults |
| | `--init-config` | | Write that example to the config path (`--force` to overwrite) |
| | `--list-workspaces` | | Print what the compositor reports about workspaces, then quit |
| | `--build-cache` | | Resize the pictures for the connected monitors, then quit |
| | `-h`, `--help` | | Help text |
| | `-V`, `--version` | | Version |

`cover` scales the picture until it covers the whole screen and crops what sticks out, centered. `fill` stretches it to the exact screen size and may distort it. Note that swaybg uses the word `fill` for what is `cover` here.

The slide time for a jump of k workspaces is `slide_speed + 0.156 * slide_speed * (k - 1)`, at most `slide_max`. With `normal` that is 0.16 s for one step, 0.21 s for three, and 0.30 s from seven steps up.

### Full example

This is what `pano_wall --print-config` prints:

```toml
# pano_wall config
# Location: ~/.config/pano_wall/config.toml (or pass --config FILE)
# Lines are key = value. Quotes are optional. A # starts a comment.
# Paths may be absolute, start with ~, or be relative to this file.
# Flags on the command line win over this file. Run pano_wall --check to see what it resolved.

[windows]
# One picture per workspace. zero is the tenth workspace, the one on the 0 key (Mod+0).
# Plain numbers work as keys too (1 = a.png, 10 = b.png) and so do eleven to twenty or 13, 14 ...
# one = ~/wallpapers/pano/slice_01.png
# two = ~/wallpapers/pano/slice_02.png
# three = ~/wallpapers/pano/slice_03.png
# four = ~/wallpapers/pano/slice_04.png
# five = ~/wallpapers/pano/slice_05.png
# six = ~/wallpapers/pano/slice_06.png
# seven = ~/wallpapers/pano/slice_07.png
# eight = ~/wallpapers/pano/slice_08.png
# nine = ~/wallpapers/pano/slice_09.png
# zero = ~/wallpapers/pano/slice_10.png
# Shown for a workspace that has no picture
# default = ~/wallpapers/plain.png
# What a workspace with no picture shows: default (the picture above) or previous (the nearest one before it)
# missing = default
# How many workspaces the wall spans. Leave it out to use the highest one set.
# count = 10

[folder]
# Instead of listing pictures: a folder of numbered pictures, slice_01.png, slice_02.png ...
# The number at the end of the name is the workspace. [windows] lines win over files with the same number.
# dir = ~/wallpapers/pano

[panorama]
# Or one long picture cut into equal slices, one slice per workspace.
# This wins over [windows] and [folder] when set.
# file = ~/wallpapers/long.png
# slices = 10

[motion]
# How long a slide of one workspace takes: fast, normal, slow, instant, or seconds like 0.2
# Longer jumps take a little longer. normal is 0.16 s for one step up to 0.30 s for far jumps.
slide_speed = normal
# Longest slide in seconds. Leave it out to scale it with slide_speed.
# slide_max = 0.30
# smooth (eased in and out, keeps its speed when you switch again mid slide), linear or ease-out
easing = smooth

[behavior]
# Workspaces past the last slice: clamp (stay on the last slice) or wrap (start again at the first)
beyond = clamp

[monitors]
# default applies to every monitor. Words: on or off, cover or fill.
# cover fills the screen and crops what sticks out, fill stretches the picture to the exact screen size.
default = on, cover
# Per monitor lines use the output name (see wlr-randr or your compositor):
# HDMI-A-1 = off
# eDP-1 = on, fill

[general]
# How to follow workspaces: auto, ext, mango, hyprland, sway, niri or none
backend = auto
# Where the resized walls are kept. Safe to delete.
# cache = ~/.cache/pano_wall
# Other wallpaper programs to stop once the wall is on screen, comma separated
# stop = swaybg, hyprpaper
# Starting pano_wall again replaces a running copy on the same display
replace = yes
```

## How workspaces are followed

Every backend ends in the same thing: "output X now shows workspace number N". Workspace N shows slice N. Workspace 0 counts as 10. Numbers past the last slice are clamped or wrapped (`beyond`). The first report for a monitor places the wall at once, later ones slide it.

With `backend = auto` the order is:

1. **ext** (`ext-workspace-v1`), the standard Wayland protocol. It is used when the compositor offers it and it gives every monitor an active workspace. It needs no compositor specific IPC and runs inside the same Wayland connection, so it costs no extra thread or process. The number of a workspace is a number at the start of its name (`3` or `3:web`), else its place in its group (sorted by the coordinates the compositor sends, else in the order announced). With several active workspaces on one monitor (Mango showing several tags) the lowest wins.
2. If ext is missing or gives no answer, the compositor IPC found in the environment:
   * **hyprland**: reads the event socket `$XDG_RUNTIME_DIR/hypr/$HYPRLAND_INSTANCE_SIGNATURE/.socket2.sock` (or `/tmp/hypr/...` for older versions). On workspace and monitor events it asks `j/monitors` and `j/workspaces` for the full state. Special workspaces are ignored. Named workspaces count by their order after the numbered ones.
   * **sway**: subscribes to `workspace` and `output` events on `$SWAYSOCK` and asks `GET_WORKSPACES` for the visible workspace of each output. Numbered workspaces use their number, named ones their place on that output.
   * **niri**: reads the event stream of `$NIRI_SOCKET` and uses the per monitor index `idx`.
   * **mango**: runs `mmsg watch tags OUTPUT` for each monitor and uses the lowest active tag. Chosen when `XDG_CURRENT_DESKTOP` contains mango or `mmsg get version` works.
3. **none**: no following, every monitor shows slice 1.

Every IPC backend treats an event only as a hint and reads the full state again, so a missed event cannot leave a monitor on the wrong slice. When the IPC socket closes it reconnects once a second while the socket file exists.

## Which compositors were tested

Tested on one machine in December 2026. Nested means the compositor ran in a window inside Mango with a throwaway config.

| Compositor | Version | ext-workspace | Tested with | Result |
|---|---|---|---|---|
| Mango | 0.16.0 | yes, one group per monitor, names `1` to `10` | live, two monitors: ext and mango (mmsg) | works, multi tag view uses the lowest tag |
| Sway | 1.12 | yes | nested: ext and sway IPC, output added and removed, mode change | works |
| Hyprland | 0.57.2 | yes | nested: ext and Hyprland socket, named and numbered workspaces, output added and removed | works |
| niri | 26.04 | yes, 2D coordinates | nested: ext and niri socket, named workspaces, panorama | works |
| river | | | not installed here | untested. Should work with ext if the version offers it, else use `backend = none` |
| labwc | | | not installed here | untested. If its version offers ext-workspace that is used, check with `--list-workspaces` |
| i3 | | | | cannot work, it is X11 and has no layer shell |
| GNOME | | | | cannot work, no layer shell |

The IPC parsers also have unit tests with recorded messages (`cargo test`).

## Hardware use

Measured on a laptop with an Intel i9-13900H (20 threads), the internal panel eDP-1 at 2880x1620 120 Hz scale 2 on the Intel Iris Xe, and an external 1920x1080 60 Hz monitor on HDMI-A-1 wired to an NVIDIA RTX 3050, under Mango 0.16, 10 slices.

| What | Measured |
|---|---|
| CPU at idle | 0 ticks in 30 s. It sleeps in `poll` until the compositor or a backend has news |
| CPU while sliding | about 2.4 ms per frame to copy one 2880x1620 crop (median, 90th percentile 3.9 ms). Five slides on both monitors at once used 0.35 s of CPU in total, roughly 25 to 30 percent of one core while a slide runs |
| Frame rate | one frame per compositor frame callback. Nested on a 120 Hz host: 8 ms gaps, a full 120 fps. eDP-1 alone reached 120 fps with the same draw path in the previous version. Both monitors sliding together under Mango: eDP-1 about 60 to 90 fps, HDMI-A-1 about 35 to 60 fps. The limit there is the compositor (it copies every HDMI frame across GPUs), not pano_wall |
| GPU | pano_wall itself uses none. It writes plain shared memory buffers. The compositor uploads one buffer per frame while a slide runs and nothing while the wall stands still |
| RAM | 320 MB resident: 267 MB is the mapped cache (file backed page cache, the kernel can drop it under pressure), 52 MB the frame buffers, under 1 MB own memory |
| Disk | the cache, 187 MB for 2880x1620 and 83 MB for 1920x1080 |
| Startup with cache | 15 ms to map both walls |
| Cache build | 0.32 s for 2880x1620 and 0.38 s for 1920x1080 from ten 2880x1620 PNGs, 0.7 s for both, peak 268 MB |
| Threads and processes | ext: one thread. mango: one thread and one `mmsg` process per monitor. Other IPC backends: one extra thread |

Rough formulas for other setups, with W x H the pixel size of a monitor and N the number of slices:

* cache on disk and mapped RAM per distinct monitor size: `N * W * H * 4` bytes. 10 slices at 3840x2160 is 332 MB, at 1920x1080 it is 83 MB.
* frame buffers per monitor: `3 * W * H * 4` bytes, of which about two thirds are touched in practice. 3840x2160 is 100 MB.
* CPU per frame: one memory copy of `W * H * 4` bytes, about 1 ms per 8 MB on this machine.
* cache build time grows with the size of the source pictures and the monitor, about 0.3 to 0.4 s per monitor for 10 slices at these sizes, using 4 threads.

To clear the cache: `rm -rf ~/.cache/pano_wall`. It is rebuilt on the next start. Old files of a monitor size are removed by themselves when the pictures or settings change.

## Limits

* The compositor needs layer shell. GNOME and X11 window managers cannot show it.
* Windows cover the wall. With tiled windows filling a monitor you see nothing of it.
* Compositors pause frame callbacks for a surface that is fully covered. A slide on a covered monitor then simply ends where it should, you see the new slice when the windows go away.
* The wall is drawn by the CPU into shared memory buffers. Very large monitors with many slices need the memory from the formulas above.
* The panorama is decoded whole when the cache is built, so a 28800x1620 picture needs about 140 MB for a moment.
* Only PNG and JPEG are read.

## Troubleshooting

**The wall does not show, only windows.** It is behind your windows. Look at an empty workspace.

**No slide on one monitor.** If that monitor is covered by windows, the compositor pauses its frame callbacks, so the slide finishes unseen. If it is not covered, run `pano_wall --list-workspaces` and check that the monitor appears with the right workspace. If it does not, try another backend with `--backend`.

**Black or another wallpaper.** Another wallpaper program is still running on the background layer. Stop it, or put it under `stop` in `[general]`.

**Dark grey screen.** No picture could be read for that workspace. Run `pano_wall --check`, it names missing files and bad lines.

**The wall follows the wrong workspace or none.** Run `pano_wall --list-workspaces`. It shows what ext-workspace reports and what the compositor IPC reports. Force a backend with `--backend sway` (or another) if `auto` picks a poor one.

**Old picture after changing a file.** The cache notices changed files by size and time. If a tool keeps both, delete `~/.cache/pano_wall` and start again.

**Cache problems or disk full.** `rm -rf ~/.cache/pano_wall`. Point `[general] cache` at a bigger disk if needed.

**"this compositor has no layer shell".** The compositor cannot host a wallpaper client. Nothing to fix on the pano_wall side.

**Two copies fight.** Each display has at most one copy, started copies replace the old one. A copy with `replace = no` keeps running, stop it with `pkill -x pano_wall`.

## Update and uninstall

Update:

```sh
cd pano_wall
cargo build --release
install -Dm755 target/release/pano_wall ~/.local/bin/pano_wall
pano_wall &          # replaces the running copy
```

Uninstall:

```sh
pkill -x pano_wall
rm ~/.local/bin/pano_wall
rm -rf ~/.cache/pano_wall ~/.config/pano_wall
```

and remove the autostart line.

## FAQ

**Why is zero the tenth workspace?** On the keyboard the 0 key comes after 9, and most configs bind Mod+0 to workspace 10. `zero`, `ten`, `0` and `10` all mean the same workspace.

**Can I have more than ten?** Yes. Add `eleven`, `twelve` ... `twenty` or any number like `13 = x.png`, or set `count`.

**Can different monitors have different pictures?** Every monitor shows the same wall, at its own size and fit. A monitor can be turned off or given another fit in `[monitors]`.

**Does it slide when I move a window to another workspace?** Only when the workspace a monitor shows changes.

**Is it heavy?** No CPU when still, one memory copy per frame while sliding. See [Hardware use](#hardware-use).

**Why not use swww or awww transitions?** Those start a new picture for every change. pano_wall moves one continuous wall at the frame rate of the monitor, and can turn around mid slide without a jump.
