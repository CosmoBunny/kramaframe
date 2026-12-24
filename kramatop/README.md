# kramatop

`kramatop` is a btop-style terminal system monitor built with [ratatui](https://ratatui.rs) and `kramaframe`. It renders a live dashboard of CPU, memory, networking, disk, GPU and running processes, using animated panels that stay smooth without wasting cycles. It is currently Linux-first, reading its metrics from `/proc`.

## Build & run

From the workspace root:

```sh
cargo run -p kramatop
```

For an optimized binary:

```sh
cargo build --release -p kramatop
./target/release/kramatop
```

## CLI flags

| Flag | Description |
| --- | --- |
| `--interval MS` | Sampling/refresh interval in milliseconds. |
| `--no-animation` | Disable panel animations (static rendering). |
| `--theme N` | Select a color theme by index. |
| `--fps N` | Maximum redraws per second (default 60; lower uses less CPU, up to 240). The menu can change it at runtime. |
| `--profile` | Print per-section CPU timings (sample, render, flush, signature, animator, layout, bars, input) when the monitor exits. |
| `--config PATH` | Config/session file (default `$XDG_CONFIG_HOME/kramatop/config.toml`). |
| `--no-session` | Do not load or save the session layout. |
| `--reset-layout` | Ignore the saved session and start from the default tiling. |
| `-h`, `--help` | Print help. |
| `-V`, `--version` | Print version. |

## Keys

| Key | Action |
| --- | --- |
| `m` / `Esc` | Open/close the menu; with help or the menu open they close it instead. |
| `1` | Toggle the CPU panel. |
| `2` | Toggle the process table. |
| `3` | Toggle the RAM panel. |
| `4` | Toggle the networking panel. |
| `5` | Toggle the disk panel. |
| `6` | Toggle the GPU panel. |
| `-` / `+` | Slower / faster refresh interval; the menu also adjusts refresh and FPS. |
| `h`, `?` | Toggle help. |
| `t` | Cycle theme. |
| `g` | Run the focused panel's action (the shortcut letter shown on its button). |
| `G` | Cycle graph style (braille, eighths, quadrants, legacy). |
| `f` | On the focused CPU graph, swap the upper graph between CPU usage and clock speed. |
| `Alt`+arrows | Move focus to the nearest panel in that direction. |
| `Alt+O` | Rotate the focused panel's split when both sides are nearly equal in area. |
| `Shift`+arrows | Move the named border one cell; if it is pinned, the opposite shared border moves instead. |
| `Shift+Alt`+arrows | Swap the focused panel with its neighbour in that direction. |
| `x` | Close the focused panel. |
| `Enter` | On the process table, open/close the selected-process monitor; elsewhere, run the focused panel's primary action (detail/graph toggle). |
| `r` | Reset the layout to the balanced default tiling. |
| Mouse | Click to focus, click `[X]` to close, click `[action]` to toggle, drag borders/corners to resize, drag the body onto another panel to swap. |
| `f` | Open the process search (name or PID). `←`/`→` (or `Home`/`End`) move the caret, `Backspace`/`Delete` edit at it, `Enter` commits the filter so results can be selected, `Esc` clears it. |
| `P` / `N` / `C` / `M` / `S` | Sort the process table by PID, name, CPU, memory or state; press the same letter again to flip the direction. |
| `↑`/`↓`, `j`/`k` | Move the process cursor or the selected disk device (when that panel has focus). |
| `Space` | Mark or unmark the process under the cursor. |
| `Shift+M` | Close the topmost overlay, like `Esc`. |
| `q`, `Ctrl-C` | Quit. |
| `↑`/`↓`, `←`/`→`, `Enter` | In the menu: select an entry, switch a panel between detail and graph (or adjust refresh/FPS), open/close it. |

Panels are arranged by a dynamic tiling tree: every split holds a ratio, so
the visible panels always fill the terminal exactly, with no gaps or
overlaps, at any size. The default is modules above and the process table
below (modules form a grid, narrow terminals stack vertically), but
`Shift`+arrows, mouse border drags and swaps reshape it freely. A newly
shown panel splits the focused container, stacking it when that container is
taller than it is wide and placing it side by side otherwise. The focused
panel's title is revealed left to right (highlighted behind the revealed
text and the single-cell gap after it) as it gains focus and drains back when
focus moves elsewhere; its border uses the accent color.
Each panel box carries its title, an `[X]` close button top-right and a
contextual `[action]` button bottom-right.

CPU and GPU bars plus the RAM/swap/cache pie regions ease from the previous
sample to the new one over one refresh interval, so their transition speed
follows `-`/`+`
(100 ms to 5 s). Blocks use eighth-step glyphs (`█▉▊▋▌▍▎▏`) for smooth fills,
and labels are eased from the same values so numbers and bars stay in sync.
Graph panels auto-range from the retained history: the left axis shows the
usage or rate scale (always from `0`), the right axis the secondary scale
(temperature, cached memory or peak rate) between its observed minimum and
maximum. Ranges are recomputed once per sample, never per frame. Each row of
the plot is a sample pushed onto the right edge, so the strip scrolls left as
new samples arrive and stays still in between (btop style). A ring of rendered
plots is reused between samples instead of rescanning history.

The process `STATE` column is a five-step sparkline of recent activity: the
state letter sets a baseline and relative CPU raises it, so a process climbs
`▁▂▃▅▇` as it gets busier. The active sort column is highlighted in the header
with a `▲`/`▼` arrow. The cursor row is inverted and marked rows keep a tinted
accent background across re-sorts and filters. `f` opens a one-line search
field on the panel's bottom row: a 0.5 s right-to-left wipe with a
fractional block edge reveals a gray surface, then the query fades in behind
a thin line cursor (`│`) with no underline. The caret moves freely through the
query (`←`/`→`, `Home`/`End`) and edits happen at its position; long queries
scroll inside the field. The filter matches a name substring or a PID.
`Enter` closes the field and keeps the filter, shown as `[filter: …]` on the
panel border, so `↑`/`↓` can select among the results; `Esc` cancels and
clears it. When the table has more rows than
fit, the panel's right border becomes a scrollbar (`║` track, `█` thumb) with
no extra column; `↑`/`↓`, `j`/`k` and the mouse wheel scroll the window. `Shift+M` closes
overlays, and the palette gained `text` and `surface` roles for primary text
and raised neutral backgrounds.

`Enter` on the process table opens a separate monitor panel. It charts up to
four processes: the rows marked with `Space`, in selection order, or the
cursor row when nothing is marked. With more than one selection, a CPU ring
and a RAM ring share the top row, painting each process's share as solid
background regions with a legend in the hole. Below them, one row per selected
process is stacked directly inside the panel frame, separated by shared `├…┤`
dividers that tee into the panel border (no extra box inside the panel). Each
row has a CPU/RAM graph (CPU grows upward, resident memory hangs downward,
history scrolling right to left on a shared scale so processes compare against
each other) and a compact sidebar vertically centered like the CPU thread box,
carrying the process name, thread count, usage (`n%` and memory) and PID. The
empty margin above or below the sidebar carries the executable path resolved
from `/proc/<pid>/exe`, wrapped on `/` boundaries. Rows
keep their core fields when short; a `[n of m]` marker on the bottom border
shows when not every selection fits. Rings only appear when at
least one full graph row still fits below them. `↑`/`↓` still move the process
selection while the
monitor has focus. `Esc`, `Enter` again, or the panel's `[X]` closes it; hiding
the process panel closes it too.

The CPU panel is graph-only (there is no CPU detail panel); its graph carries
a small thread box on its right, vertically
centered in the panel, with one line per core: the thread index on a light
background, a gray-backed cyan usage sparkline, then the gray-backed
temperature (heat-coloured) and usage. Index columns widen evenly for two- and
three-digit thread numbers. When the panel is too short for one row per thread
the box compacts sideways: threads fill columns top to bottom (four become 2x2
with two body rows, or 4x1 with one; six become 3x2), and the box reserves the
full width of those columns (falling back to the corner value if the graph
would get too narrow). The axis maximum and current total CPU percentage (or
frequency in `freq` view) sit on the box's top border, and the observed
temperature range on its bottom border. The bottom border of the panel itself
shows the short CPU model and clock speed (`[i5-4210U @ 2.70 GHz]`) on the
left and a `[freq]` button on the right (the CPU graph has no `[detail]`
button); `f` swaps the upper graph between CPU usage and clock speed while the
lower temperature graph stays in place.

The RAM panel has no graph/detail toggle. It shows two solid-background pie
rings side by side: physical memory split into used, available and cached
regions, and swap split into used and available regions (or a muted `No swap`
placeholder). Each ring carries a colour-coded legend in its hole. Below the
rings is a hardware readout: `DRAM:` type and `Freq:` probed once from SMBIOS
(`dmidecode`) or EDAC sysfs when readable, then `Size`, `Usage` and `Swap`
formatted as `7.7G`, `6.6G (89%)` and `3.3G/12G (27%)`.

The NET detail view uses the same scrolling graph-row style as the process
monitor: up to four interfaces are ordered by cumulative download + upload
bytes (most used first) and stacked with shared `├…┤` dividers, each with an
upload (↑, upper half) and download (↓, lower half) history graph on a fixed
1 MB/s scale, with `▁` / `▔` as the zero-traffic baseline across the full width.
The compact centered
sidebar names the interface (`[wlp3s0]`), lists cumulative `↓` / `↑` totals
inside the box and carries the live rates (`↑ 6MB/s | ↓ 2MB/s`) on its bottom
border. `[graph]` still toggles the
full-panel aggregate network graph.

The disk panel groups real mounted filesystems by whole storage device
(`sda`, `nvme0n1`; pseudo filesystems and duplicate bind mounts are dropped),
with the device holding `/` first, and `↑`/`↓` (or `j`/`k`) change the
selected device. The selected device is drawn as a floppy icon: a solid light
body with a boxed capacity tag (for example `512GB`) and three full-width label
lines in its inner window. The margin the original art drew as `*` means available
space and is painted as a gray surface background, not a star glyph, and the
interior is otherwise transparent. There is no separate long usage bar beside
the floppy. Beside it are the storage name, mounted filesystem count,
used/total, free space and percentage. The Disk graph shows aggregate
read/write I/O on top (from `/proc/diskstats`) and the selected device's usage
history below; the footer shows drive health from NVMe sysfs or a cached
background `smartctl -A` probe.

Memory sizes and network rates use `K`/`M`/`G`/`T` units instead of
`KiB`/`MiB` suffixes. Summary labels keep aligned columns (`43.4    K`) while
the process table uses compact values (`48.0 M`) so the unit stays next to
the number, right-aligned in the `MEM` column so digits and units line up.

## Session layout

The layout, visible panels, graph style and focused panel are saved to
`$XDG_CONFIG_HOME/kramatop/config.toml` (or `~/.config/kramatop/config.toml`)
and restored on the next launch. Splits store ratios, so a session adapts to a
different terminal size. Delete the file, pass `--reset-layout`, or use
`--no-session` to start fresh.

## How it stays light

- **procfs sampling** – metrics are read straight from `/proc` on an interval, with no daemon or background collector. Reads reuse their buffers, memory (`statm`) is only read for rows that can be shown, and the heavier process scan is throttled to 500 ms when the refresh interval is shorter, and keeps only the rows the process panel can display.
- **Dirty-frame skipping** – frames are only redrawn when something actually changed, and graph plots are cached in a small ring so animation frames reuse them instead of re-rendering history.
- **Allocation-free rendering** – the hot render path reuses buffers instead of allocating per frame.
- **Idle animations stop** – kramaframe animations come to rest when nothing is happening; even the bar easing redraws only when a visible cell or percentage changes. With nothing animating, the event loop sleeps until the next sample instead of waking every frame, so an idle monitor costs almost nothing.
- **No stale frames** – every panel clears its own rect before drawing and the frame signature covers every rendered field, so shrinking or switching panels cannot leave ghost content behind.

## Project layout

```
kramatop/
├── src/
│   ├── main.rs          # entry point, CLI parsing, event loop, terminal setup
│   ├── app.rs           # state, panel composition, focus/layout, mouse/keys, frame signature
│   ├── animator.rs      # kramaframe timelines: layout tween, panel fades, overlays, bars
│   ├── bars.rs          # eased bar values driven by the refresh interval
│   ├── config.rs        # runtime options and session persistence
│   ├── fmt.rs           # allocation-free label formatting
│   ├── history.rs       # ring buffers, cached axis ranges and rendered plot ring
│   ├── layout.rs        # panel set and modes
│   │   └── tree.rs      # dynamic tiling tree: splits, ratios, swaps, session encoding
│   ├── theme.rs         # color themes and fading
│   ├── metrics/
│   │   ├── mod.rs       # snapshot types and the Metrics trait
│   │   ├── procfs.rs    # Linux /proc sampling
│   │   ├── net.rs       # /proc/net/dev parsing and rates
│   │   ├── disk.rs      # statvfs mounts, diskstats I/O, NVMe/SMART health
│   │   └── gpu.rs       # amdgpu / NVIDIA / i915 probes, rate-limited
│   └── ui/
│       ├── mod.rs       # panel dispatch, overlays
│       ├── frame.rs     # panel chrome: title, [X], [action], focus marker
│       ├── bar.rs       # shared block bars
│       ├── cpu.rs       # CPU panel
│       ├── memory.rs    # RAM/swap panel
│       ├── net.rs       # network panel
│       ├── gpu.rs       # GPU panel
│       ├── process.rs   # process table
│       ├── monitor.rs   # selected-process CPU/RAM monitor panel
│       ├── disk.rs      # mount floppy gauge and details
│       ├── graph.rs     # history graph renderer (braille/blocks)
│       ├── graphs.rs    # the graph panels
│       ├── menu.rs      # the `m` menu
│       └── help.rs      # animated help overlay
└── Cargo.toml
```

## Demo recordings

`tools/demo` contains a headless recorder that drives detached `tmux` sessions
with real key actions, rasterizes their ANSI panes with a Nerd Font onto a
clean dark canvas, draws an animated caption bar below the terminal and encodes
MP4 + GIF with `ffmpeg`. No host terminal or desktop appears in the output.

```sh
cargo build --release -p kramatop -p kramatop-demo
./target/release/demo-record --mode both --out assets/demo
```

`--mode solo` renders the key-action walkthrough, `--mode compare` renders a
split `kramatop` / `btop` comparison, and `--mode preview` writes sample PNG
frames only. A companion `demo-load` binary spawns named dummy workloads
(`kramademo_cpu1`, `kramademo_cpu2`, `kramademo_mem1`, `kramademo_focus`) via
`prctl(PR_SET_NAME)` so both monitors show the same rows.
